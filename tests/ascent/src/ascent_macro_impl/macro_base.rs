/// Compiler-side helper kept with the macro implementation so the package has
/// no separate Ascent base crate.
pub fn update<T: Default>(reference: &mut T, f: impl FnOnce(T) -> T) {
    let old = std::mem::take(reference);
    *reference = f(old);
}
