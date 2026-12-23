//! Gates, Boolean mask gates and the depth-independent gating tree for StreamFLOW.

pub mod adapt;
pub mod curly;
pub mod discover;
pub mod expr;
pub mod gate;
pub mod gatingml;
pub mod gatingml_import;
pub mod mask;
pub mod review;
pub mod tree;
pub mod workspace;
pub mod wsp;

pub use gate::{EdgeRule, EventView, Gate, GateError, GateKind, Quad};
pub use mask::Mask;
pub use tree::{BoolExpr, Evaluation, GateTree, NodeId, NodeKind, TreeError, Warning};
pub use workspace::{NodeMeta, SampleGates, WorkspaceError};
