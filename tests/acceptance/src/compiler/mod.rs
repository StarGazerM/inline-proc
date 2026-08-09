mod codegen;
mod parse;

pub fn make_const(input: TokenStream) -> TokenStream {
    let (name, value) = parse::const_input(input);
    codegen::const_item(name, value)
}
