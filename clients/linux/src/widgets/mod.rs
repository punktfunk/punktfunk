//! Widgets the shell's pages share.

// The guarded FlowBox `child-activated → activate` bridge the host card grid uses.
pub mod flow;
// The shell's icons: Lucide marks stroked from the console's own shared table.
pub mod lucide;
// The switcher header and primary menu every destination shares.
pub mod chrome;
// The drop-down row whose value stays readable beside a long caption.
pub mod combo;
