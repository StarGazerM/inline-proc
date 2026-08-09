use super::*;

pub fn const_item(name: syn::Ident, value: syn::Expr) -> TokenStream {
    quote! {
        pub const #name: i32 = #value;
    }
}
