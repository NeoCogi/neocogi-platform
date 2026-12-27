//! Fragment effects in evaluation order. Both the source checker and
//! receiving writer visit callees before callers. All child expressions
//! and sub-blocks have earlier rows, so neither walk needs recursion.
use super::*;

mod uniform;
pub use uniform::UniformControl;

/// Operations requiring uniform execution among surviving fragment invocations.
pub fn requires_uniform_control(op: ProgramBuiltin) -> bool {
    matches!(op, ProgramBuiltin::Dpdx | ProgramBuiltin::Dpdy | ProgramBuiltin::Fwidth) || TextureOp::from_tag(op).is_some_and(TextureOp::implicit)
}

/// One byte per structural occurrence. A discard also exits the current
/// function, whereas a return has no termination effect on its caller.
#[derive(Default, Clone, Copy)]
struct Flow(u8);

impl Flow {
    /// May evaluate an implicit LOD sample or an explicit derivative.
    const DERIVATIVE: Self = Self(1);
    /// At least one path leaves the current function.
    const EXIT: Self = Self(2);
    /// Break or continue inside the nearest loop.
    const JUMP: Self = Self(8);
    /// Termination persists across calls.
    const DISCARD: Self = Self(Self::EXIT.0 | 4);

    /// Whether this occurrence or a child has the specified effect.
    fn contains(self, effect: Self) -> bool {
        self.0 & effect.0 == effect.0
    }
}

/// Derived execution requirements of one complete checked function.
#[derive(Clone, Copy, Default)]
pub struct FunctionEffects {
    /// Includes explicit derivatives and implicit fragment LOD sampling.
    pub derivatives: bool,
    /// Includes discards reached through value calls and statement calls.
    pub uses_discard: bool,
}
