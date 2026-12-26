//! WGSL requires one value per physical location. Keep the selected
//! function in its original types and adapt only the stage entry point.
use super::*;
use super::super::writer::Field;
use crate::render::{abi::ShaderScalar, shader::IoLocation};

/// Standalone inspection can expose every logical leaf before device
/// admission. A linked program still uses at most 16 rows. Each width
/// includes holes so that lane indices always match its declaration.
type Rows = [Option<IoLocation>; 64];

impl Writer<'_, Wgsl> {
    /// Identity layouts retain the direct entry signature.
    pub(super) fn wrapped(&self) -> bool {
        matches!(self.dialect.layout, crate::render::compiler::variant::Layout::Mapped(_))
    }

    /// A forced empty projection still emits a wrapper for built-ins.
    fn fields(&self) -> &[(IoLocation, crate::render::abi::ShaderVaryingAssignment)] {
        let crate::render::compiler::variant::Layout::Mapped(fields) = &self.dialect.layout else {
            unreachable!("entry wrapper requires a projection")
        };
        fields
    }

    /// All leaves sharing a row have a common qualifier and component
    /// family. The highest occupied lane determines its physical type.
    fn rows(&self) -> Rows {
        let mut rows: Rows = [None; 64];
        for &(mut field, address) in self.fields() {
            let index = address.row as usize;
            field.location = address.row;
            field.shape.components = (address.component + field.shape.components).max(rows[index].map_or(0, |r| r.shape.components));
            rows[index] = Some(field);
        }
        rows
    }

    /// Declare rows in location order. Keep width-one rows scalar.
    fn row_declarations(&self, rows: &Rows) -> Vec<String> {
        rows.iter()
            .flatten()
            .map(|&row| {
                let scalar = match row.shape.kind {
                    ShaderScalar::Float32 => Scalar::Float,
                    ShaderScalar::Sint32 => Scalar::Sint,
                    ShaderScalar::Uint32 => Scalar::Uint,
                    _ => unreachable!("validated interstage family"),
                };
                let ty = match row.shape.components {
                    1 => Ty::Scalar(scalar),
                    n => Ty::Vector(scalar, n),
                };
                let attribute = Self::attribute(&Some(Binding::Location(row)));
                format!("{attribute}r{}: {},", row.location, self.ty(&ty))
            })
            .collect()
    }

    /// Find a leaf by its logical ID after validation of the whole map.
    fn address(&self, leaf: IoLocation, rows: &Rows) -> (u32, u8, u8) {
        let (_, a) = self.fields().iter().find(|(v, _)| *v == leaf).expect("validated varying");
        let width = rows[a.row as usize].unwrap().shape.components;
        (a.row, a.component, width)
    }

    /// Built-ins and the opposite direction use their own locations.
    fn direct(&self, field: &Field, name: &str) -> String {
        let attr = match field.binding {
            Some(Binding::Location(v)) => format!("@location({}) ", v.location),
            _ => Self::attribute(&field.binding),
        };
        format!("{attr}{},", self.decl(&field.ty, name))
    }

    /// Rebuild a source argument from independent attributes or fragment
    /// inputs. A swizzle of one component produces a scalar in WGSL.
    fn argument(&self, field: Field, name: &str, rows: Option<&Rows>, declarations: &mut Vec<String>) -> String {
        if let Some(children) = field.split() {
            let args = children
                .enumerate()
                .map(|(j, child)| self.argument(child, &format!("{name}_{j}"), rows, declarations))
                .collect::<Vec<_>>()
                .join(", ");
            return format!("{}({args})", self.ty(&field.ty));
        }
        if matches!(field.binding, Some(Binding::Builtin(BuiltinIo::DepthRange))) {
            return "nc_meta.depth.xyz".into();
        }
        if let Ty::Struct(i) = field.ty {
            let args = self
                .m
                .members(i)
                .iter()
                .enumerate()
                .map(|(j, m)| self.argument(self.m.field(m.type_id, m.binding.into()), &format!("{name}_{j}"), rows, declarations))
                .collect::<Vec<_>>()
                .join(", ");
            return format!("{}({args})", self.ty(&field.ty));
        }
        if let (Some(rows), Some(Binding::Location(leaf))) = (rows, &field.binding) {
            if self.dialect.layout.omits(leaf.location) {
                return self.zero(&field.ty);
            }
            let (row, lane, width) = self.address(*leaf, rows);
            if width == leaf.shape.components {
                return format!("nc_in.r{row}");
            }
            let lanes = &"xyzw"[lane as usize..(lane + leaf.shape.components) as usize];
            return format!("nc_in.r{row}.{lanes}");
        }
        declarations.push(self.direct(&field, name));
        format!("nc_in.{name}")
    }

    /// Scatter the result of a single invocation. WGSL permits indexed
    /// vector writes, but multi-component swizzles cannot be assigned.
    fn output_leaf(&self, field: Field, name: &str, value: &str, rows: Option<&Rows>, declarations: &mut Vec<String>, stores: &mut Vec<String>) {
        if let Some(children) = field.split() {
            for (j, child) in children.enumerate() {
                self.output_leaf(child, &format!("{name}_{j}"), &format!("{value}[{j}]"), rows, declarations, stores);
            }
            return;
        }
        if let (Some(rows), Some(Binding::Location(leaf))) = (rows, &field.binding) {
            if self.dialect.layout.omits(leaf.location) {
                return;
            }
            let (row, lane, width) = self.address(*leaf, rows);
            if width == leaf.shape.components {
                stores.push(format!("nc_out.r{row} = {value};"));
            } else {
                for i in 0..leaf.shape.components {
                    let suffix = if leaf.shape.components == 1 { String::new() } else { format!("[{i}]") };
                    stores.push(format!("nc_out.r{row}[{}] = {value}{suffix};", lane + i));
                }
            }
            return;
        }
        declarations.push(self.direct(&field, name));
        stores.push(format!("nc_out.{name} = {value};"));
    }

    /// Invoke the ordinary helper exactly once. Function-local default
    /// initialization fills all unoccupied lanes with typed zero.
    pub(super) fn entry_wrapper(&mut self, f: ProgramFunction) {
        let vertex = self.m.view.header().stage == GpuShaderStage::Vertex;
        let rows = self.rows();
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        let mut stores = Vec::new();
        if vertex {
            outputs = self.row_declarations(&rows)
        } else {
            inputs = self.row_declarations(&rows)
        }
        let arguments = self
            .m
            .params(f)
            .enumerate()
            .map(|(i, p)| self.argument(p, &format!("a{i}"), (!vertex).then_some(&rows), &mut inputs))
            .collect::<Vec<_>>()
            .join(", ");
        let result = self.m.field(f.result_type, f.result_binding.into());
        let void = result.ty == Ty::Void;
        let packed = vertex.then_some(&rows);
        if let Ty::Struct(i) = result.ty {
            for (j, member) in self.m.members(i).iter().enumerate() {
                self.output_leaf(
                    self.m.field(member.type_id, member.binding.into()),
                    &format!("b{j}"),
                    &format!("nc_value.m{j}"),
                    packed,
                    &mut outputs,
                    &mut stores,
                );
            }
        } else if !void {
            self.output_leaf(result, "b0", "nc_value", packed, &mut outputs, &mut stores);
        }
        let params = if inputs.is_empty() {
            ""
        } else {
            self.line("struct nc_inputs {");
            for decl in inputs {
                self.line(decl);
            }
            self.line("}");
            "nc_in: nc_inputs"
        };
        if void {
            self.line(format!("@fragment fn nc_main({params}) {{"));
            self.line(format!("nc_f{}({arguments});", f.symbol_ordinal));
            self.line("}");
            return;
        }
        self.line("struct nc_outputs {");
        for decl in outputs {
            self.line(decl);
        }
        self.line("}");
        let stage = if vertex { "vertex" } else { "fragment" };
        self.line(format!("@{stage} fn nc_main({params}) -> nc_outputs {{"));
        self.line(format!("let nc_value = nc_f{}({arguments});", f.symbol_ordinal));
        self.line("var nc_out: nc_outputs;");
        for store in stores {
            self.line(store);
        }
        self.line("return nc_out;");
        self.line("}");
    }
}
