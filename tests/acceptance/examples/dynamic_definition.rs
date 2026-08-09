#[inline_proc::proc_macro]
fn identity(input: TokenStream) -> TokenStream {
    input
}

macro_rules! define_macro {
    () => {
        #[inline_proc::proc_macro]
        fn generated(input: TokenStream) -> TokenStream {
            input
        }
    };
}

define_macro!();

fn main() {
    let _: i32 = identity!(generated!(42));
}
