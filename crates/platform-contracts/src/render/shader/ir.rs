//! Portable selected shader program and renderer writer contracts.
//!
//! Expression children use typed occurrence IDs, even when two operands
//! refer to the same local declaration.
//!
//! ```compile_fail,E0308
//! use neocogi_platform_contracts::render::shader::ir::*;
//! let expr = ProgramExprKind::Binary {
//!     op: ProgramBinary::Add,
//!     left: LocalId { index: 0 },
//!     right: ExprId { index: 1 },
//! };
//! ```
include!(env!("IDL_NEOCOGI_SHADER"));
