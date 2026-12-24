//! Lexical assignment resolution and inferred mutability, before shared type validation.
use super::{Diagnostic, Node, Value, SUBSCRIPT, form};
use std::collections::HashMap;

/// Parameter writes get a private local copy; ordinary locals identify their original declaration.
#[derive(Clone, Copy)]
enum Binding {
    /// Immutable incoming value, copied into a mutable local only when assigned in this frontend.
    Parameter(bool),
    /// Declaration byte position, unique among handwritten binding statements.
    Local(usize),
}
/// One function's lexical names and writes; shader resources remain the semantic checker's authority.
struct Resolver {
    /// Innermost scope is last. Names declared in a suite do not escape it.
    /// Lookup only. Syntax order controls diagnostics and generated copies,
    /// including repeated names in a signature pending semantic validation.
    scopes: Vec<HashMap<String, Binding>>,
    /// Original declarations requiring mutable storage.
    written: Vec<usize>,
}
/// Lower ordinary assignments to declarations or stores, then mark only written locals mutable.
pub(super) fn resolve<'a>(body: &mut Vec<Node<'a>>, parameters: &[Node<'a>]) -> Result<(), Diagnostic> {
    let mut resolver = Resolver {
        scopes: vec![
            parameters
                .iter()
                .map(|p| Ok((p.list()?[0].atom()?.to_owned(), Binding::Parameter(false))))
                .collect::<Result<_, Diagnostic>>()?,
        ],
        written: Vec::new(),
    };
    resolver.block(body)?;
    // Marking is a single read-only pass after resolution. Sort once to
    // retain logarithmic membership checks without a second name map.
    resolver.written.sort_unstable();
    resolver.written.dedup();
    mark(body, &resolver.written)?;
    let mut copies = Vec::new();
    for (index, parameter) in parameters.iter().enumerate() {
        let name = &parameter.list()?[0];
        // Syntax limits precede signature validation. Each parameter with
        // the written name contributes a copy, including duplicate names
        // which the later checker will reject in a small enough program.
        if matches!(resolver.scopes[0].get(name.atom()?), Some(Binding::Parameter(true))) {
            // A prefix copy refers to the already checked parameter by position.
            // Its name must remain outside the first handwritten declaration scope.
            copies.push(form(parameter.offset, "$copy", vec![Node::word(name.offset, index.to_string())])?);
        }
    }
    copies.append(body);
    *body = copies;
    Ok(())
}
/// A write path must retain its root; the shared checker owns final lvalue/type admission.
fn root<'a, 'b>(node: &'b Node<'a>) -> Option<&'b str> {
    if let Ok(name) = node.atom() {
        return Some(name);
    }
    let values = node.list().ok()?;
    if values.len() == 3 && matches!(values[0].atom().ok(), Some("." | SUBSCRIPT)) {
        root(&values[1])
    } else {
        None
    }
}
impl Resolver {
    /// Declare once in this exact lexical scope; explicit annotations may shadow an outer name.
    fn declare(&mut self, name: &Node<'_>, offset: usize) -> Result<(), Diagnostic> {
        let name_text = name.atom()?;
        if self.scopes.last().unwrap().contains_key(name_text) {
            return Err(name.error("duplicate local declaration in this block"));
        }
        self.scopes.last_mut().unwrap().insert(name_text.to_owned(), Binding::Local(offset));
        Ok(())
    }
    /// Every nested branch/loop owns a new scope, matching the existing typed IR contract.
    fn block(&mut self, statements: &mut [Node<'_>]) -> Result<(), Diagnostic> {
        self.scopes.push(HashMap::new());
        for statement in statements {
            let offset = statement.offset;
            let Value::List(values) = &mut statement.value else {
                unreachable!("parser emits statement forms")
            };
            match values[0].atom()? {
                "$assign" => {
                    let plain = values[1].atom().is_ok();
                    let binding = root(&values[1]).and_then(|name| self.scopes.iter_mut().rev().find_map(|scope| scope.get_mut(name)));
                    if binding.is_none() && plain {
                        self.declare(&values[1], offset)?;
                        values[0] = Node::word(offset, "let");
                    } else {
                        match binding {
                            Some(Binding::Local(offset)) => {
                                self.written.push(*offset);
                            }
                            Some(Binding::Parameter(written)) => {
                                *written = true;
                            }
                            None => {}
                        }
                        values[0] = Node::word(offset, "set");
                    }
                }
                "$declare" => {
                    self.declare(&values[1], offset)?;
                    values[0] = Node::word(offset, if values.len() == 3 { "$typed-zero" } else { "let" });
                }
                "let" => self.declare(&values[1], offset)?, // Compiler-generated eager snapshots.
                "if" => {
                    for branch in &mut values[2..] {
                        let Value::List(block) = &mut branch.value else { unreachable!() };
                        self.block(&mut block[1..])?;
                    }
                }
                "while" => self.block(&mut values[2..])?,
                _ => {}
            }
        }
        self.scopes.pop();
        Ok(())
    }
}
/// Update declaration storage only after all writes, including later nested writes, are known.
fn mark(statements: &mut [Node<'_>], written: &[usize]) -> Result<(), Diagnostic> {
    for statement in statements {
        let Value::List(values) = &mut statement.value else { unreachable!() };
        match values[0].atom()? {
            "let" if written.binary_search(&statement.offset).is_ok() => {
                values[0] = Node::word(statement.offset, if values.len() == 3 { "$var" } else { "var" })
            }
            "if" => {
                for branch in &mut values[2..] {
                    let Value::List(block) = &mut branch.value else { unreachable!() };
                    mark(&mut block[1..], written)?;
                }
            }
            "while" => mark(&mut values[2..], written)?,
            _ => {}
        }
    }
    Ok(())
}

/// Diagnostics must retain the ordering of syntax admission and signature
/// checks. A write to a duplicate name contributes one copy per position.
#[test]
fn generated_copies_count_before_duplicate_parameter_diagnostics() {
    let parameter = Node::form(0, vec![Node::word(0, "x"), Node::word(2, "f32")]).unwrap();
    let mut body = vec![form(8, "$assign", vec![Node::word(8, "x"), Node::word(12, "1.0")]).unwrap()];
    resolve(&mut body, &[parameter.clone(), parameter]).unwrap();
    assert_eq!(body.len(), 3);
    for (i, copy) in body[..2].iter().enumerate() {
        let nodes = copy.list().unwrap();
        assert_eq!(nodes[0].atom().unwrap(), "$copy");
        assert_eq!(nodes[1].number().unwrap() as usize, i);
    }
    let source = format!("def f({}):\n    x = 1.0\n", "x:f32,".repeat(20_000));
    let Err(d) = super::parse(&source) else {
        panic!("generated copies must exceed the syntax limit")
    };
    assert_eq!(d.message, "syntax complexity limit exceeded");
}
