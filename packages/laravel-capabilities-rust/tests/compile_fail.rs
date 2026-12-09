//! RS-004: a capability without an `authorize` impl does not compile.

#[test]
fn a_capability_without_authorize_does_not_compile() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/*.rs");
}
