use laravel_capabilities::prelude::*;

// `Caller` is `#[non_exhaustive]` (RS-016): a match outside the crate needs a wildcard arm, so
// the next caller is not a breaking change.
fn label(caller: Caller) -> &'static str {
    match caller {
        Caller::Web => "browser",
        Caller::Http => "token",
        Caller::Cli => "token",
        Caller::Artisan => "console",
    }
}

fn main() {
    let _ = label(Caller::Web);
}
