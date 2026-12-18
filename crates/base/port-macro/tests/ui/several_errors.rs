use uima_port_macro::{HasPort, has_port};

#[has_port]
pub trait Clock {}

struct System;
impl Clock for System {}

#[derive(HasPort)]
struct Ctx {
    #[has_port()]
    a: System,
    #[has_port(Clock<u8>)]
    b: System,
    #[has_port(Clock)]
    c: System,
    #[has_port(Clock)]
    d: System,
}

// The derive's errors are the only ones, since the port it takes still has its impl.
fn clock(ctx: &Ctx) -> &System {
    ctx.clock()
}

fn main() {}
