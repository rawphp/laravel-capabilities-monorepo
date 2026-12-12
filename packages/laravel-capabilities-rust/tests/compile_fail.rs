//! RS-004: a capability without an `authorize` impl does not compile. RS-016: a match on
//! `Caller` outside the crate without a wildcard arm does not compile.

#[test]
fn contracts_that_must_not_compile() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/*.rs");
}
