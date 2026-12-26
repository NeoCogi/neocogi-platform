//! Extended structured statements lower directly into the shared arena.
//! Keep every user expression and every arm body exactly once. A back
//! edge reuses the same condition and step without copying syntax.
use super::*;
use ProgramExprKind as E;
use ProgramStatement as S;

/// A switch may need a one-iteration loop for local breaks. A continue
/// inside that loop must still reach the closest enclosing source loop.
pub(super) struct Switch {
    /// Real loop depth on entry. A deeper loop owns both jumps itself.
    depth: usize,
    /// Whether an arm jumps to the end of this switch.
    has_break: bool,
    /// Lazily allocated flag carrying a continue across this boundary.
    forward: Option<usize>,
}

impl Checker<'_, '_> {
    /// Private names cannot be written in either frontend. Allocate them
    /// under the same function limit as user declarations.
    fn hidden(&mut self, node: &Node<'_>, ty: Ty, mutable: bool) -> Result<usize, CheckError> {
        self.declare(node, format!("$control{}", self.locals.len()), ty, mutable, UNKNOWN)
    }

    /// Each read or destination is a fresh structural occurrence.
    fn read_control(&mut self, slot: usize) -> Result<ExprId, CheckError> {
        Ok(self.emit(self.locals[slot].ty.clone(), E::Local(self.local(slot)), None)?.id)
    }

    /// Emit a flag or arm index with its canonical type.
    fn control_literal(&mut self, value: Literal) -> Result<ExprId, CheckError> {
        let ty = match value {
            Literal::Bool(_) => Scalar::Bool,
            Literal::Uint(_) => Scalar::Uint,
            _ => unreachable!("control literal"),
        };
        Ok(self.emit(Ty::Scalar(ty), E::Literal(value.into()), None)?.id)
    }

    /// One assignment to a private control variable.
    fn set_control(&mut self, slot: usize, value: Literal) -> Result<S, CheckError> {
        Ok(S::Store {
            destination: self.read_control(slot)?,
            value: self.control_literal(value)?,
        })
    }

    /// A guard has an empty alternative. Both child ranges are allocated
    /// before their owning statement, as required by the V2 reader.
    fn guard(&mut self, condition: ExprId, body: Vec<S>) -> Result<S, CheckError> {
        Ok(S::If {
            condition,
            then_block: self.arena.statements(body)?,
            else_block: self.arena.statements(Vec::new())?,
        })
    }

    /// Build a single test with a fresh read of the private variable.
    fn binary_control(&mut self, slot: usize, op: ProgramBinary, right: ExprId) -> Result<ExprId, CheckError> {
        let left = self.read_control(slot)?;
        Ok(self.emit(Ty::Scalar(Scalar::Bool), E::Binary { op, left, right }, None)?.id)
    }

    /// A header may declare a variable only in its initializer. Empty
    /// parentheses omit either action. A header cannot jump into its body.
    fn action(&mut self, node: &Node<'_>, init: bool) -> Result<Vec<S>, CheckError> {
        let Some(head) = node.list()?.first() else { return Ok(Vec::new()) };
        match head.atom()? {
            "set" | "call" => {}
            "let" | "var" if init => {}
            _ => return Err(head.error("expected a for initializer or update").into()),
        }
        let (action, _) = self.block(std::slice::from_ref(node))?;
        if let [S::Let { local, .. }] = action.as_slice() {
            // The single initializer declaration remains visible in the
            // fresh loop scope through its test, update and nested body.
            let scope = self.scopes.last_mut().unwrap();
            debug_assert!(init && scope.is_empty());
            arena::push(scope, (local.index - self.base) as usize)?;
        }
        Ok(action)
    }

    /// Generate a loop header reached by both fallthrough and continue.
    /// For executes its step before every test except the first. Do-while
    /// skips its first test. Break bypasses the entire next header.
    pub(super) fn iteration(&mut self, node: &Node<'_>, v: &[Node<'_>], out: &mut Vec<S>) -> Result<(), CheckError> {
        let post_test = v[0].atom()? == "do-while";
        let (test_index, body_start) = if post_test { (1, 2) } else { (2, 4) };
        if v.len() <= body_start {
            return Err(node.error("expected (for INIT CONDITION STEP BODY...) or (do-while CONDITION BODY...)").into());
        }
        self.scopes.push(Vec::new());
        if !post_test {
            arena::append(out, self.action(&v[1], true)?)?;
        }
        let condition = self.condition(&v[test_index])?.id;
        let first = self.hidden(node, Ty::Scalar(Scalar::Bool), true)?;
        arena::push(
            out,
            S::Let {
                local: self.local(first),
                initializer: Some(self.control_literal(Literal::Bool(true))?).into(),
            },
        )?;
        let mut header = Vec::new();
        let test = if post_test {
            // The existing short-circuit lowering guards all condition
            // work, including a prefix introduced by helper expansion.
            self.binary_control(first, ProgramBinary::Or, condition)?
        } else {
            let step = self.action(&v[3], false)?;
            if !step.is_empty() {
                let initial = self.read_control(first)?;
                let again = self
                    .emit(Ty::Scalar(Scalar::Bool), E::Unary { op: ProgramUnary::Not, operand: initial }, None)?
                    .id;
                arena::push(&mut header, self.guard(again, step)?)?;
            }
            let stop = self
                .emit(
                    Ty::Scalar(Scalar::Bool),
                    E::Unary {
                        op: ProgramUnary::Not,
                        operand: condition,
                    },
                    None,
                )?
                .id;
            arena::push(&mut header, self.guard(stop, vec![S::Break])?)?;
            self.control_literal(Literal::Bool(true))?
        };
        arena::push(&mut header, self.set_control(first, Literal::Bool(false))?)?;
        self.loops += 1;
        let (body, _) = self.block(&v[body_start..])?;
        self.loops -= 1;
        self.scopes.pop();
        arena::append(&mut header, body)?;
        arena::push(
            out,
            S::While {
                condition: test,
                body: self.arena.statements(header)?,
            },
        )?;
        Ok(())
    }

    /// Transfer control across at most one switch. At its exit, repeat
    /// the same operation for its parent until a real loop is reached.
    pub(super) fn jump(&mut self, node: &Node<'_>, resume: bool, body: &mut Vec<S>) -> Result<(), CheckError> {
        if self.loops == 0 && (resume || self.switches.is_empty()) {
            return Err(node.error("break requires a loop or switch and continue requires a loop").into());
        }
        let Some(arm) = self.switches.last_mut().filter(|arm| arm.depth == self.loops) else {
            arena::push(body, if resume { S::Continue } else { S::Break })?;
            return Ok(());
        };
        arm.has_break = true;
        if resume {
            let flag = if let Some(flag) = arm.forward {
                flag
            } else {
                let flag = self.hidden(node, Ty::Scalar(Scalar::Bool), true)?;
                self.switches.last_mut().unwrap().forward = Some(flag);
                flag
            };
            arena::push(body, self.set_control(flag, Literal::Bool(true))?)?;
        }
        arena::push(body, S::Break)?;
        Ok(())
    }

    /// Record the first matching arm before executing any arm. Default
    /// may occur anywhere. Testing the start index against each ordinal
    /// gives ordered fallthrough without duplicating any arm body.
    pub(super) fn switch(&mut self, node: &Node<'_>, v: &[Node<'_>], out: &mut Vec<S>) -> Result<bool, CheckError> {
        if v.len() < 3 {
            return Err(node.error("expected (switch SELECTOR (case VALUE BODY...) ... [(default BODY...)])").into());
        }
        let selector = self.expr(&v[1])?;
        if !matches!(selector.ty, Ty::Scalar(Scalar::Sint | Scalar::Uint)) {
            return Err(v[1].error("switch selector must be i32 or u32").into());
        }
        let arms = &v[2..];
        let mut default = None;
        let mut labels = Vec::new();
        arena::reserve(&mut labels, arms.len())?;
        for (i, arm) in arms.iter().enumerate() {
            match arm.list()? {
                [keyword, label, ..] if keyword.atom()? == "case" => {
                    let constant = self.integer_constant(label, "case requires a constant integer")?;
                    let bits = match (&selector.ty, constant) {
                        (Ty::Scalar(Scalar::Sint), Literal::Sint(n)) => n as u32,
                        (Ty::Scalar(Scalar::Uint), Literal::Uint(n)) => n,
                        _ => return Err(label.error("case must match the selector's signedness").into()),
                    };
                    let value = self.emit(selector.ty.clone(), E::Literal(constant.into()), None)?.id;
                    labels.push((bits, i, value));
                }
                [keyword, ..] if keyword.atom()? == "default" => {
                    if default.replace(i).is_some() {
                        return Err(arm.error("duplicate switch default").into());
                    }
                }
                _ => return Err(arm.error("expected (case VALUE BODY...) or (default BODY...)").into()),
            }
        }
        labels.sort_unstable_by_key(|row| row.0);
        for pair in labels.windows(2) {
            if pair[0].0 == pair[1].0 {
                return Err(arms[pair[1].1].error("duplicate switch case").into());
            }
        }
        let key = self.hidden(node, selector.ty, false)?;
        let first = self.hidden(node, Ty::Scalar(Scalar::Uint), true)?;
        arena::push(
            out,
            S::Let {
                local: self.local(key),
                initializer: Some(selector.id).into(),
            },
        )?;
        let initial = self.control_literal(Literal::Uint(arena::count(default.unwrap_or(arms.len()))?))?;
        arena::push(
            out,
            S::Let {
                local: self.local(first),
                initializer: Some(initial).into(),
            },
        )?;
        for (_, ordinal, value) in labels {
            let matches = self.binary_control(key, ProgramBinary::Equal, value)?;
            let start = self.set_control(first, Literal::Uint(arena::count(ordinal)?))?;
            arena::push(out, self.guard(matches, vec![start])?)?;
        }

        arena::push(
            &mut self.switches,
            Switch {
                depth: self.loops,
                has_break: false,
                forward: None,
            },
        )?;
        let mut body = Vec::new();
        let mut terminal = false;
        for (i, arm) in arms.iter().enumerate() {
            let fields = arm.list()?;
            let (statements, exits) = self.block(&fields[if default == Some(i) { 1 } else { 2 }..])?;
            // With a default and no jumps, every surviving path reaches
            // the last arm. Preserve its terminal return in the typed IR.
            if i + 1 == arms.len() && default.is_some() && !self.switches.last().unwrap().has_break {
                arena::append(&mut body, statements)?;
                terminal = exits;
            } else {
                let ordinal = self.control_literal(Literal::Uint(arena::count(i)?))?;
                let reached = self.binary_control(first, ProgramBinary::LessEqual, ordinal)?;
                arena::push(&mut body, self.guard(reached, statements)?)?;
            }
        }
        let switch = self.switches.pop().unwrap();
        if switch.has_break {
            if let Some(flag) = switch.forward {
                arena::push(
                    out,
                    S::Let {
                        local: self.local(flag),
                        initializer: None.into(),
                    },
                )?;
            }
            arena::push(&mut body, S::Break)?;
            let condition = self.control_literal(Literal::Bool(true))?;
            arena::push(
                out,
                S::While {
                    condition,
                    body: self.arena.statements(body)?,
                },
            )?;
            if let Some(flag) = switch.forward {
                let mut resume = Vec::new();
                self.jump(node, true, &mut resume)?;
                let requested = self.read_control(flag)?;
                arena::push(out, self.guard(requested, resume)?)?;
            }
        } else {
            arena::append(out, body)?;
        }
        Ok(terminal)
    }
}
