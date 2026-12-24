use crate::{Json, Res};

pub fn handle(cmd: &str, _args: &Json) -> Res {
    Err(format!("not implemented: {cmd}"))
}

pub fn shutdown() {}
