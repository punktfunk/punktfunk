//! What the console decides, apart from what it draws.
//!
//! [`Events`] reads the slots the service and the host write into and says what is new, each
//! change once. [`crate::shell::Shell`] calls it on every input and before every frame, and acts on
//! each event in turn.
//!
//! Nothing here names Skia, the component library, the renderer or a view:
//! `scripts/ci/check-console-layers.sh` fails on one that does.

mod sync;

pub(crate) use sync::{Event, Events, Now};
