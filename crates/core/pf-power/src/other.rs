use super::{Cause, Verb};

pub(super) fn probe(_verb: Verb) -> Result<(), Cause> {
    Err(Cause::NotSupported)
}

pub(super) fn act(_verb: Verb, _reason: &str) -> Result<(), Cause> {
    Err(Cause::NotSupported)
}
