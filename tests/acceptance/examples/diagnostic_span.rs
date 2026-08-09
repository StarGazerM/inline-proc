#[inline_proc::proc_macro]
fn reject(input: syn::Ident) -> TokenStream {
    syn::Error::new(input.span(), "native-span-marker").into_compile_error()
}

fn main() {
    reject!(this_exact_identifier);
}
