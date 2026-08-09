#[inline_proc::proc_macro]
fn twice(input: TokenStream) -> TokenStream {
    quote!((#input) * 2)
}

#[inline_proc::proc_macro]
fn make_struct(input: syn::Ident) -> TokenStream {
    quote! {
        #[derive(Debug, Default, Eq, PartialEq)]
        pub struct #input {
            pub value: usize,
        }
    }
}

#[inline_proc::proc_macro]
fn caller_secret(_: TokenStream) -> TokenStream {
    quote!(secret)
}

#[inline_proc::proc_macro]
fn string_item(_: TokenStream) -> String {
    "struct GeneratedFromString;".to_owned()
}

#[inline_proc::proc_macro]
fn unit_output(_: TokenStream) {}

#[inline_proc::proc_macro]
mod arithmetic {
    pub struct AddInput {
        left: syn::Expr,
        right: syn::Expr,
    }

    impl syn::parse::Parse for AddInput {
        fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
            let left = input.parse()?;
            input.parse::<syn::Token![,]>()?;
            let right = input.parse()?;
            Ok(Self { left, right })
        }
    }

    pub fn add(input: AddInput) -> TokenStream {
        let AddInput { left, right } = input;
        quote!((#left) + (#right))
    }
}

inline_proc::proc_macro_module! {
    #[inline_proc(dependencies = ["proc-macro2", "quote", "syn"], strict_dependencies)]
    mod compiler;
}

macro_rules! invoke_existing_proc_macro {
    ($expression:expr) => {
        twice!($expression)
    };
}

pub const ANSWER: i32 = invoke_existing_proc_macro!(21);
make_struct!(GeneratedInTheSameCrate);
string_item!();
unit_output!();
compiler::make_const!(GENERATED_BY_MODULE = 40 + 2);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn functions_are_macros_in_their_defining_crate() {
        assert_eq!(ANSWER, 42);
        assert_eq!(twice!(7 + 2), 18);
        assert_eq!(arithmetic::add!(20 + 1, 21), 42);
        let generated = GeneratedInTheSameCrate { value: 9 };
        assert_eq!(generated.value, 9);
        let _ = GeneratedFromString;
    }

    #[test]
    fn out_of_line_compiler_modules_keep_their_source_tree() {
        assert_eq!(GENERATED_BY_MODULE, 42);
    }

    #[test]
    fn empty_input_uses_the_real_call_site_span() {
        let secret = 42;
        assert_eq!(caller_secret!(), secret);
    }
}
