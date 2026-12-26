//! Bounded import of immutable compiler exports. Callers retain their provider
//! charge across construction, copying, errors and final destruction of this reader.
use neocogi_platform_contracts::render::abi::*;
use crate::render::shader::{*};
use neocogi_com_sdk::{ComArc, INcStringAbi, INcBytesAbi, ComStringExt, ComBytesExt, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE, NC_E_OUT_OF_MEMORY};

/// Owned foreign exports admitted before receiving code allocation. Metadata is
/// separately bounded and deliberately excluded from the code-payload receipt.
/// Set `EXTENDED` for the full logical interface. A compact receiver
/// accepts only directly addressable scalar and vector locations.
pub struct ShaderReader<const EXTENDED: bool> {
    /// Retains the immutable report until all post-copy agreement checks finish.
    report: ComArc<IShaderCompilationAbi>,
    /// Stage and encoding checked against the requested artifact.
    header: ShaderHeader,
    /// Selected entry name.
    entry: ComArc<INcStringAbi>,
    /// The sole admitted code export, in the encoding specified by the header.
    code: ComArc<INcBytesAbi>,
    /// Bounded reflection for comparison after copying, with no foreign item owners.
    metadata: Reflection,
    /// Expected entry in fixed scratch to avoid an uncharged receiving allocation.
    expected_entry: [u8; 128],
    /// Verified entry length and initialized scratch prefix.
    expected_len: usize,
    /// Verified size of the code export in bytes.
    code_len: usize,
}
impl<const EXTENDED: bool> ShaderReader<EXTENDED> {
    /// Admits the selected artifact using actual export lengths and item collections.
    /// Failure releases all acquired foreign owners.
    pub fn new(report: ComArc<IShaderCompilationAbi>, stage: GpuShaderStage, target: ShaderTarget, entry: &[u8], cap: usize) -> Result<Self, NcStatus> {
        if !matches!(stage, GpuShaderStage::Vertex | GpuShaderStage::Fragment)
            || !matches!(target, ShaderTarget::Wgsl | ShaderTarget::SpirV | ShaderTarget::GlslEs300)
            || entry.is_empty()
            || entry.len() > 128
        {
            return Err(NC_E_INVALID_ARG);
        }
        let status = NcStatus::from_code(report.status().into_result()?);
        if status != neocogi_com_sdk::NC_OK {
            return Err(if status.is_err() { status } else { NC_E_INVALID_ARG });
        }
        let header = report.header().into_result()?;
        if (stage == GpuShaderStage::Vertex && (header.fragment_position || header.front_facing))
            || (!EXTENDED && header.reads_depth_range)
            || ((header.uses_discard || header.writes_depth || header.reads_point_coord) && (!EXTENDED || stage != GpuShaderStage::Fragment))
            || (header.writes_point_size && (!EXTENDED || stage != GpuShaderStage::Vertex))
            || (EXTENDED && target == ShaderTarget::Wgsl && (header.writes_point_size || header.reads_point_coord))
            || header.stage != stage
            || header.target != target
            || header.revision != ast::PROGRAM_REVISION
        {
            return Err(NC_E_INVALID_ARG);
        }
        if u64::from(header.program_bytes) > ast::MAX_PROGRAM_BYTES {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let entry_object = report.entry_point().into_result()?;
        let code = report.code().into_result()?;
        let entry_len = entry_object.byte_len()?;
        let code_len = code.len()?;
        entry_len
            .checked_add(code_len)
            .filter(|bytes| *bytes <= cap.min(MAX_SHADER_ARTIFACT_BYTES) as u64)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        if entry_len != entry.len() as u64 || code_len == 0 || (target == ShaderTarget::SpirV && (code_len < 20 || code_len % 4 != 0)) {
            return Err(NC_E_INVALID_ARG);
        }
        let code_len = code_len as usize;
        let metadata = reflection::<EXTENDED>(&report, stage, target, code_len)?;
        let mut expected_entry = [0; 128];
        expected_entry[..entry.len()].copy_from_slice(entry);
        Ok(Self {
            report,
            header,
            entry: entry_object,
            code,
            metadata,
            expected_entry,
            expected_len: entry.len(),
            code_len,
        })
    }
    /// Receiving code allocations may start only after the caller reserves this charge.
    /// The sum was checked against both caps before narrowing the lengths.
    pub fn byte_len(&self) -> usize {
        self.expected_len + self.code_len
    }
    /// Immutable header admitted with the original stage, target and entry.
    pub fn header(&self) -> ShaderHeader {
        self.header
    }
    /// Size of the decoded selected rows retained by the compiler for later
    /// specialization. The receiving code copy has its own payload charge.
    pub fn program_bytes(&self) -> usize {
        self.header.program_bytes as usize
    }
    /// Release the temporary exports while transferring only the immutable
    /// report. The caller keeps the provider receipt until report release.
    pub fn into_compilation(self) -> ComArc<IShaderCompilationAbi> {
        self.report
    }
    /// Copies a complete plain snapshot. Foreign exports never enter native caches.
    /// The caller must drop this reader before refunding its provider reservation.
    pub fn copy(&self) -> Result<Shader, NcStatus> {
        let entry = string(&self.entry, self.expected_len)?;
        if entry.as_bytes() != &self.expected_entry[..self.expected_len] {
            return Err(NC_E_INVALID_ARG);
        }
        let code = ShaderCode::copy_export(&self.code, self.header.target, self.code_len)?;
        let metadata = reflection::<EXTENDED>(&self.report, self.header.stage, self.header.target, self.code_len)?;
        let header = self.report.header().into_result()?;
        if header != self.header || metadata != self.metadata || self.entry.byte_len()? != self.expected_len as u64 || self.code.len()? != self.code_len as u64
        {
            return Err(NC_E_INVALID_ARG);
        }
        let (inputs, outputs, uniforms, textures) = metadata;
        Ok(Shader {
            stage: self.header.stage,
            fragment_position: header.fragment_position,
            front_facing: header.front_facing,
            uses_discard: header.uses_discard,
            writes_depth: header.writes_depth,
            writes_point_size: header.writes_point_size,
            reads_point_coord: header.reads_point_coord,
            reads_depth_range: header.reads_depth_range,
            entry,
            code,
            inputs,
            outputs,
            uniforms,
            textures,
        })
    }
}
/// Reads exactly the previously admitted immutable UTF-8 length and detects length changes.
fn string(value: &ComArc<INcStringAbi>, len: usize) -> Result<String, NcStatus> {
    if value.byte_len()? != len as u64 {
        return Err(NC_E_INVALID_ARG);
    }
    let result = value.to_string_bounded(len)?;
    if result.len() != len || value.byte_len()? != len as u64 {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(result)
}
/// Decode one admitted text payload without a second full allocation. UTF-8 and
/// exact lengths are checked before publishing a Rust String; SPIR-V never uses this path.
fn code_text(value: &ComArc<INcBytesAbi>, len: usize) -> Result<String, NcStatus> {
    if value.len()? != len as u64 {
        return Err(NC_E_INVALID_ARG);
    }
    let bytes = value.to_vec_bounded(len)?;
    if bytes.len() != len || value.len()? != len as u64 {
        return Err(NC_E_INVALID_ARG);
    }
    String::from_utf8(bytes).map_err(|_| NC_E_INVALID_ARG)
}
/// Decodes LE words into aligned storage with bounded stack scratch, never a second
/// full byte allocation. Exact-write SDK calls must initialize the complete output.
fn spirv_words(value: &ComArc<INcBytesAbi>, words: usize) -> Result<Vec<u32>, NcStatus> {
    let len = words.checked_mul(4).ok_or(NC_E_OUT_OF_RANGE)?;
    if words < 5 || value.len()? != len as u64 {
        return Err(NC_E_INVALID_ARG);
    }
    let mut output = Vec::new();
    output.try_reserve_exact(words).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    let mut scratch = [0u8; 4096];
    for offset in (0..len).step_by(scratch.len()) {
        let count = (len - offset).min(scratch.len());
        value.copy_to(offset as u64, &mut scratch[..count])?;
        for word in scratch[..count].as_chunks::<4>().0 {
            output.push(u32::from_le_bytes(*word));
        }
    }
    if output[0] != 0x07230203 || value.len()? != len as u64 {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(output)
}
/// Metadata is bounded separately from code, and contains no opaque implementation types.
type Reflection = (Vec<IoLocation>, Vec<IoLocation>, Vec<Uniform>, Vec<SampledTexture>);
/// Copies independently accessible items and verifies finite qualifiers and uniqueness.
fn reflection<const EXTENDED: bool>(
    report: &ComArc<IShaderCompilationAbi>,
    stage: GpuShaderStage,
    target: ShaderTarget,
    name_limit: usize,
) -> Result<Reflection, NcStatus> {
    let inputs = locations::<EXTENDED>(report.inputs().into_result()?, stage, ShaderDirection::Input)?;
    let outputs = locations::<EXTENDED>(report.outputs().into_result()?, stage, ShaderDirection::Output)?;
    if EXTENDED && stage == GpuShaderStage::Fragment && outputs.iter().any(|v| v.columns != 1) {
        return Err(NC_E_INVALID_ARG);
    }
    if !EXTENDED
        && stage == GpuShaderStage::Fragment
        && (outputs.len() != 1
            || outputs[0].location != 0
            || outputs[0].shape
                != (IoShape {
                    kind: ShaderScalar::Float32,
                    components: 4,
                }))
    {
        return Err(NC_E_INVALID_ARG);
    }
    let limits = BindingLimits::profile(EXTENDED);
    let list = report.uniforms().into_result()?;
    let count = list.len().into_result()?;
    if count > limits.uniforms {
        return Err(NC_E_OUT_OF_RANGE);
    }
    let mut uniforms = Vec::<Uniform>::new();
    for index in 0..count {
        let item = list.get(index).into_result()?;
        let info = item.info().into_result()?;
        if info.stage != stage || info.slot >= limits.uniforms || info.byte_len == 0 || info.byte_len > 16384 || uniforms.iter().any(|v| v.slot == info.slot) {
            return Err(NC_E_INVALID_ARG);
        }
        let gl_block = if target == ShaderTarget::GlslEs300 {
            Some(native_name(
                &item.glsl_block_name().into_result()?,
                name_limit,
                Uniform::glsl_name(stage, info.slot),
            )?)
        } else {
            None
        };
        let again = item.info().into_result()?;
        if info.stage != again.stage || info.slot != again.slot || info.byte_len != again.byte_len {
            return Err(NC_E_INVALID_ARG);
        }
        uniforms.push(Uniform {
            slot: info.slot,
            byte_len: info.byte_len,
            gl_block,
        });
    }
    if list.len().into_result()? != count {
        return Err(NC_E_INVALID_ARG);
    }
    let list = report.sampled_textures().into_result()?;
    let count = list.len().into_result()?;
    if count > limits.textures {
        return Err(NC_E_OUT_OF_RANGE);
    }
    let mut textures = Vec::<SampledTexture>::new();
    let mut pairs = 0u16;
    for index in 0..count {
        let item = list.get(index).into_result()?;
        let info = item.info().into_result()?;
        if info.stage != stage
            || !info.sampled.valid_shader_type(EXTENDED)
            || (EXTENDED
                && target == ShaderTarget::Wgsl
                && info.uses_sample
                && matches!(
                    info.sampled.sample,
                    crate::render::abi::GpuSampleType::Sint | crate::render::abi::GpuSampleType::Uint
                ))
            || (info.uses_load
                && (info.sampled.dimension == crate::render::abi::GpuTextureDimension::Cube
                    || info.sampled.sample == crate::render::abi::GpuSampleType::Shadow))
            || !(info.uses_sample || info.uses_load || info.uses_dimensions)
            || (!EXTENDED && info.count != 1)
        {
            return Err(NC_E_INVALID_ARG);
        }
        let mask = BindingLimits::mask(info.slot, info.count, limits.textures).ok_or(NC_E_INVALID_ARG)?;
        if pairs & mask != 0 {
            return Err(NC_E_INVALID_ARG);
        }
        pairs |= mask;
        let gl_name = if target == ShaderTarget::GlslEs300 {
            // Only the first name crosses COM. The highest member's
            // spelling is the longest implied name in this interval.
            if EXTENDED && info.count > 1 && SampledTexture::glsl_name(stage, info.slot + info.count - 1).len() > name_limit {
                return Err(NC_E_OUT_OF_RANGE);
            }
            Some(native_name(
                &item.glsl_name().into_result()?,
                name_limit,
                SampledTexture::glsl_name(stage, info.slot),
            )?)
        } else {
            None
        };
        let again = item.info().into_result()?;
        if info != again {
            return Err(NC_E_INVALID_ARG);
        }
        textures.push(SampledTexture { info, gl_name });
    }
    if list.len().into_result()? != count {
        return Err(NC_E_INVALID_ARG);
    }
    Ok((inputs, outputs, uniforms, textures))
}
/// Exact stage, class and slot spellings make the namespace disjoint,
/// including the generated names of inactive array elements. A foreign
/// length cannot force an allocation larger than the expected name.
fn native_name(value: &ComArc<INcStringAbi>, limit: usize, expected: String) -> Result<String, NcStatus> {
    let len = usize::try_from(value.byte_len()?).map_err(|_| NC_E_OUT_OF_RANGE)?;
    if len == 0 || len > limit {
        return Err(NC_E_OUT_OF_RANGE);
    }
    if len != expected.len() || string(value, len)? != expected {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(expected)
}
/// Checks the bounded collection and each location against its stage and direction.
fn locations<const EXTENDED: bool>(list: ComArc<IShaderLocationsAbi>, stage: GpuShaderStage, direction: ShaderDirection) -> Result<Vec<IoLocation>, NcStatus> {
    let count = list.len().into_result()?;
    let limit = IoLocation::limit(stage, direction == ShaderDirection::Input);
    let limit = if EXTENDED { limit } else { limit.min(16) };
    if count > limit {
        return Err(NC_E_OUT_OF_RANGE);
    }
    let mut values = Vec::<IoLocation>::new();
    for index in 0..count {
        let item = list.get(index).into_result()?;
        let v = item.info().into_result()?;
        if !EXTENDED && (v.first_location != v.location || v.elements != 1 || v.columns != 1) {
            return Err(NC_E_INVALID_ARG);
        }
        let location = IoLocation {
            location: v.location,
            first_location: v.first_location,
            columns: v.columns,
            elements: v.elements,
            shape: IoShape { kind: v.scalar, components: v.components },
            qualifier: v.qualifier,
        };
        if v.stage != stage || v.direction != direction || v.location >= limit || !location.is_valid() {
            return Err(NC_E_INVALID_ARG);
        }
        let again = item.info().into_result()?;
        if v != again {
            return Err(NC_E_INVALID_ARG);
        }
        values.push(location);
    }
    if list.len().into_result()? != count {
        return Err(NC_E_INVALID_ARG);
    }
    IoLocation::order(&mut values);
    if values.windows(2).any(|pair| pair[0].location == pair[1].location) {
        return Err(NC_E_INVALID_ARG);
    }
    if !EXTENDED {
        return Ok(values);
    }
    // Each complete interval must be present exactly once, with identical
    // origin, shape and interpolation even when a provider reorders rows.
    let mut remaining = &values[..];
    while let Some(first) = remaining.first() {
        for expected in first.leaves() {
            if remaining.first() != Some(&expected) {
                return Err(NC_E_INVALID_ARG);
            }
            remaining = &remaining[1..];
        }
    }
    Ok(values)
}

impl ShaderCode {
    /// Copy one admitted immutable byte export, checking the live length
    /// before and after transfer. Reject invalid encoding, empty text and
    /// misaligned SPIR-V payload lengths before publication. The caller
    /// supplies the exact length admitted after checking its code budget.
    pub fn copy_export(code: &ComArc<INcBytesAbi>, target: ShaderTarget, admitted: usize) -> Result<Self, NcStatus> {
        if admitted > MAX_SHADER_ARTIFACT_BYTES {
            return Err(NC_E_OUT_OF_RANGE);
        }
        if admitted == 0 {
            return Err(NC_E_INVALID_ARG);
        }
        // Each encoding-specific copy verifies this exact length across
        // transfer. Do not re-read a changed length as a new admission.
        let len = admitted;
        match target {
            ShaderTarget::Wgsl => Ok(Self::Wgsl(code_text(code, len)?)),
            ShaderTarget::GlslEs300 => Ok(Self::GlslEs300(code_text(code, len)?)),
            ShaderTarget::SpirV if len.is_multiple_of(4) => Ok(Self::SpirV(spirv_words(code, len / 4)?)),
            _ => Err(NC_E_INVALID_ARG),
        }
    }
}
