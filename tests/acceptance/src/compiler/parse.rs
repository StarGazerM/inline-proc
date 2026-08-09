use super::*;

pub fn const_input(input: TokenStream) -> (syn::Ident, syn::Expr) {
    let assignment: syn::ExprAssign = syn::parse2(input).expect("expected NAME = expression");
    let syn::Expr::Path(name) = *assignment.left else {
        panic!("expected an identifier on the left side");
    };
    let ident = name
        .path
        .get_ident()
        .expect("expected a bare identifier")
        .clone();
    (ident, *assignment.right)
}
