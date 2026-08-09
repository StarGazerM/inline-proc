//! Cargo-side bootstrap for package-local, span-preserving procedural macros.
//!
//! The authored definition remains an ordinary tagged function/module in the
//! consumer target. Before Cargo compiles that target, this driver extracts
//! each literal definition into a private, genuine `proc-macro` crate. A rustc
//! workspace wrapper injects those crates with `--extern`; the tag attribute
//! then becomes a direct macro import. Invocation tokens therefore stay on
//! rustc's native proc-macro bridge for the entire expansion.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
};

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use serde::{Deserialize, Serialize};
use syn::{Attribute, Item, ItemFn, ItemMod, Visibility};

const WRAPPER_MODE: &str = "INLINE_PROC_WRAPPER_MODE";
const REGISTRY_PATH: &str = "INLINE_PROC_NATIVE_REGISTRY";
const NATIVE_DEFINITIONS: &str = "INLINE_PROC_NATIVE_DEFINITIONS";
const REAL_RUSTDOC: &str = "INLINE_PROC_REAL_RUSTDOC";
const NATIVE_ALIAS_PREFIX: &str = "__inline_proc_native_";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
struct CargoMetadata {
    packages: Vec<CargoPackage>,
    resolve: Option<CargoResolve>,
    workspace_members: Vec<String>,
    workspace_root: PathBuf,
    target_directory: PathBuf,
}

#[derive(Deserialize)]
struct CargoResolve {
    nodes: Vec<CargoNode>,
}

#[derive(Deserialize)]
struct CargoNode {
    id: String,
    dependencies: Vec<String>,
}

#[derive(Deserialize)]
struct CargoPackage {
    id: String,
    name: String,
    manifest_path: PathBuf,
    targets: Vec<CargoTarget>,
}

#[derive(Deserialize)]
struct CargoTarget {
    kind: Vec<String>,
    src_path: PathBuf,
}

#[derive(Clone, Default)]
struct MacroConfig {
    dependencies: BTreeSet<String>,
    strict_dependencies: bool,
}

struct Entry {
    public_name: syn::Ident,
    implementation: TokenStream,
}

enum DefinitionBody {
    Function(Box<ItemFn>),
    Module {
        file_attrs: Vec<Attribute>,
        items: Vec<Item>,
    },
}

struct Definition {
    key: String,
    config: MacroConfig,
    body: DefinitionBody,
}

#[derive(Clone, Serialize, Deserialize)]
struct Artifact {
    key: String,
    alias: String,
    dylib: PathBuf,
    entries: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Registry {
    targets: BTreeMap<PathBuf, Vec<Artifact>>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("cargo-inline-proc: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    match env::var(WRAPPER_MODE).ok().as_deref() {
        Some("rustc") => {
            let first_argument_is_rustc = env::args_os()
                .nth(1)
                .and_then(|path| PathBuf::from(path).file_name().map(OsString::from))
                .and_then(|name| name.into_string().ok())
                .is_some_and(|name| name.starts_with("rustc"));
            return wrapper_main(!first_argument_is_rustc);
        }
        Some("rustdoc") => return wrapper_main(true),
        _ => {}
    }

    driver_main()
}

fn driver_main() -> Result<()> {
    let mut cargo_args = env::args_os().skip(1).collect::<Vec<_>>();
    if cargo_args.first().is_some_and(|arg| arg == "inline-proc") {
        cargo_args.remove(0);
    }
    if cargo_args.is_empty() {
        cargo_args.push(OsString::from("test"));
    }

    let toolchain = cargo_args
        .first()
        .and_then(|arg| arg.to_str())
        .filter(|arg| arg.starts_with('+'))
        .map(str::to_owned);
    let manifest_path = find_manifest_path(&cargo_args);
    let metadata = load_metadata(toolchain.as_deref(), manifest_path.as_deref())?;
    let workspace_members = metadata
        .workspace_members
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let selected_packages = selected_package_closure(&cargo_args, &metadata, &workspace_members);
    let native_root = metadata.target_directory.join("inline-proc-native");
    let generated_root = native_root.join("generated");
    let build_root = native_root
        .join("build")
        .join(compiler_cache_key(toolchain.as_deref())?);
    fs::create_dir_all(&generated_root)?;
    fs::create_dir_all(&build_root)?;

    let workspace_manifest = metadata.workspace_root.join("Cargo.toml");

    let mut registry = Registry::default();
    let mut built = BTreeMap::<String, Artifact>::new();
    let mut definition_count = 0usize;

    for package in metadata
        .packages
        .iter()
        .filter(|package| workspace_members.contains(package.id.as_str()))
        .filter(|package| selected_packages.contains(package.id.as_str()))
    {
        let edition = package_edition(&package.manifest_path)?;
        let mut package_target_paths = Vec::new();
        let mut package_artifacts = Vec::new();
        for target in &package.targets {
            if target.kind.iter().any(|kind| kind == "custom-build") {
                continue;
            }
            let source_path = canonical(&target.src_path)?;
            package_target_paths.push(source_path.clone());
            let mut definitions = Vec::new();
            scan_source_file(&source_path, &mut definitions)?;

            for definition in definitions {
                definition_count += 1;
                let rendered_dependencies = render_dependencies(
                    &package.manifest_path,
                    &workspace_manifest,
                    &definition.config,
                )?;
                let generated_source = render_proc_macro_source(&definition)?;
                let entries = definition_entries(&definition);
                let content_hash = content_hash(&generated_source, &rendered_dependencies);
                let cache_key = format!("{}-{content_hash}", definition.key);

                let artifact = if let Some(artifact) = built.get(&cache_key) {
                    artifact.clone()
                } else {
                    let alias = format!("{NATIVE_ALIAS_PREFIX}{}", definition.key);
                    let crate_dir = generated_root.join(&cache_key);
                    materialize_crate(
                        &crate_dir,
                        &definition.key,
                        &edition,
                        &rendered_dependencies,
                        &generated_source,
                    )?;
                    let dylib = build_proc_macro(
                        &crate_dir.join("Cargo.toml"),
                        &build_root,
                        &alias,
                        toolchain.as_deref(),
                    )?;
                    let artifact = Artifact {
                        key: definition.key.clone(),
                        alias,
                        dylib,
                        entries,
                    };
                    built.insert(cache_key, artifact.clone());
                    artifact
                };
                package_artifacts.push(artifact);
            }
        }
        package_artifacts.sort_by(|a, b| a.key.cmp(&b.key));
        package_artifacts.dedup_by(|a, b| a.key == b.key);
        if !package_artifacts.is_empty() {
            for source_path in package_target_paths {
                registry
                    .targets
                    .insert(source_path, package_artifacts.clone());
            }
        }
    }

    let registry_path = native_root.join("registry.json");
    write_if_changed(&registry_path, &serde_json::to_vec_pretty(&registry)?)?;
    let stamp = registry_stamp(&registry)?;

    eprintln!(
        "inline-proc: prepared {definition_count} native definition(s) for {} target(s)",
        registry.targets.len()
    );

    let current_exe = env::current_exe()?.canonicalize()?;
    let mut command = Command::new("cargo");
    command.args(&cargo_args);
    command.env("RUSTC_WORKSPACE_WRAPPER", &current_exe);
    command.env(WRAPPER_MODE, "rustc");
    command.env(REGISTRY_PATH, &registry_path);
    command.env(REAL_RUSTDOC, real_rustdoc(toolchain.as_deref()));
    command.env("RUSTDOC", &current_exe);
    add_fingerprint_stamp(&mut command, &stamp);

    exit_with(command.status()?)
}

fn wrapper_main(rustdoc_mode: bool) -> Result<()> {
    let registry_path = env::var_os(REGISTRY_PATH).ok_or("native registry path is missing")?;
    let registry: Registry = serde_json::from_slice(&fs::read(registry_path)?)?;
    let mut args = env::args_os().skip(1).collect::<Vec<_>>();

    let program = if rustdoc_mode {
        PathBuf::from(env::var_os(REAL_RUSTDOC).unwrap_or_else(|| OsString::from("rustdoc")))
    } else {
        if args.is_empty() {
            return Err("rustc wrapper did not receive the real compiler path".into());
        }
        PathBuf::from(args.remove(0))
    };

    let source = args
        .iter()
        .filter_map(|arg| Path::new(arg).to_str().map(|_| PathBuf::from(arg)))
        .find(|path| path.extension().is_some_and(|ext| ext == "rs") && path.exists())
        .and_then(|path| canonical(&path).ok());

    let artifacts = source
        .as_ref()
        .and_then(|source| registry.targets.get(source))
        .cloned()
        .unwrap_or_default();

    let mut command = Command::new(program);
    command.args(&args);
    command.env_remove(WRAPPER_MODE);
    if !artifacts.is_empty() {
        command.env(
            NATIVE_DEFINITIONS,
            artifacts
                .iter()
                .map(|artifact| format!("{}={}", artifact.key, artifact.entries.join(",")))
                .collect::<Vec<_>>()
                .join(";"),
        );
        for artifact in artifacts {
            if let Some(parent) = artifact.dylib.parent() {
                command.arg("-L");
                command.arg(format!("dependency={}", parent.display()));
            }
            command.arg("--extern");
            command.arg(format!("{}={}", artifact.alias, artifact.dylib.display()));
        }
    } else {
        command.env_remove(NATIVE_DEFINITIONS);
    }

    exit_with(command.status()?)
}

fn exit_with(status: ExitStatus) -> Result<()> {
    std::process::exit(status.code().unwrap_or(1));
}

fn find_manifest_path(args: &[OsString]) -> Option<PathBuf> {
    for (index, arg) in args.iter().enumerate() {
        let text = arg.to_string_lossy();
        if text == "--manifest-path" {
            return args.get(index + 1).map(PathBuf::from);
        }
        if let Some(path) = text.strip_prefix("--manifest-path=") {
            return Some(PathBuf::from(path));
        }
    }
    None
}

fn selected_package_closure(
    args: &[OsString],
    metadata: &CargoMetadata,
    workspace_members: &BTreeSet<&str>,
) -> BTreeSet<String> {
    let mut packages = BTreeSet::new();
    for (index, arg) in args.iter().enumerate() {
        let text = arg.to_string_lossy();
        if matches!(text.as_ref(), "-p" | "--package") {
            if let Some(name) = args.get(index + 1).and_then(|name| name.to_str()) {
                packages.insert(name.to_owned());
            }
        } else if let Some(name) = text.strip_prefix("--package=") {
            packages.insert(name.to_owned());
        }
    }

    if packages.is_empty() {
        return workspace_members
            .iter()
            .map(|member| (*member).to_owned())
            .collect();
    }

    let roots = metadata
        .packages
        .iter()
        .filter(|package| {
            packages.iter().any(|requested| {
                requested == &package.name
                    || requested
                        .split_once('@')
                        .is_some_and(|(name, _)| name == package.name)
            })
        })
        .map(|package| package.id.clone())
        .collect::<Vec<_>>();
    let nodes = metadata
        .resolve
        .as_ref()
        .map(|resolve| {
            resolve
                .nodes
                .iter()
                .map(|node| (node.id.as_str(), node.dependencies.as_slice()))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();

    let mut selected = BTreeSet::new();
    let mut pending = VecDeque::from(roots);
    while let Some(package) = pending.pop_front() {
        if !selected.insert(package.clone()) {
            continue;
        }
        for dependency in nodes
            .get(package.as_str())
            .into_iter()
            .flat_map(|deps| *deps)
        {
            if workspace_members.contains(dependency.as_str()) {
                pending.push_back(dependency.clone());
            }
        }
    }
    selected
}

fn load_metadata(toolchain: Option<&str>, manifest_path: Option<&Path>) -> Result<CargoMetadata> {
    let mut command = Command::new("cargo");
    if let Some(toolchain) = toolchain {
        command.arg(toolchain);
    }
    command.args(["metadata", "--format-version", "1"]);
    if let Some(manifest_path) = manifest_path {
        command.arg("--manifest-path").arg(manifest_path);
    }
    let output = command.output()?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn compiler_cache_key(toolchain: Option<&str>) -> Result<String> {
    let mut command = Command::new("rustc");
    if let Some(toolchain) = toolchain {
        command.arg(toolchain);
    }
    command.arg("-vV");
    let output = command.output()?;
    if !output.status.success() {
        return Err(format!(
            "failed to identify rustc:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(blake3::hash(&output.stdout).to_hex()[..16].to_owned())
}

fn scan_source_file(path: &Path, definitions: &mut Vec<Definition>) -> Result<()> {
    let source = fs::read_to_string(path)?;
    let file = syn::parse_file(&source)
        .map_err(|error| format!("failed to parse {}: {error}", path.display()))?;
    let module_dir = module_dir_for_source(path)?;
    scan_items(&file.items, path, &module_dir, definitions)
}

fn scan_items(
    items: &[Item],
    source_path: &Path,
    module_dir: &Path,
    definitions: &mut Vec<Definition>,
) -> Result<()> {
    for item in items {
        match item {
            Item::Fn(item_fn) => {
                if let Some(attr) = item_fn.attrs.iter().find(|attr| is_tag_attr(attr)) {
                    let mut function = item_fn.clone();
                    function.attrs.retain(|attr| !is_tag_attr(attr));
                    strip_cfg_attrs(&mut function.attrs);
                    definitions.push(Definition {
                        key: definition_key(source_path, &item_fn.sig.ident),
                        config: config_from_attr(attr)?,
                        body: DefinitionBody::Function(Box::new(function)),
                    });
                }
            }
            Item::Mod(item_mod) => {
                if let Some(attr) = item_mod.attrs.iter().find(|attr| is_tag_attr(attr)) {
                    let config = config_from_attr(attr)?;
                    definitions.push(module_definition(
                        item_mod.clone(),
                        source_path,
                        module_dir,
                        config,
                    )?);
                    continue;
                }

                if let Some((_, nested)) = &item_mod.content {
                    scan_items(
                        nested,
                        source_path,
                        &module_dir.join(item_mod.ident.to_string()),
                        definitions,
                    )?;
                } else if let Ok(nested_path) =
                    resolve_declared_module(module_dir, &item_mod.ident, &item_mod.attrs)
                {
                    scan_source_file(&nested_path, definitions)?;
                }
            }
            Item::Macro(item_macro) if is_module_macro(&item_macro.mac.path) => {
                let mut item_mod: ItemMod = syn::parse2(item_macro.mac.tokens.clone())?;
                let config_index = item_mod
                    .attrs
                    .iter()
                    .position(|attr| attr.path().is_ident("inline_proc"));
                let config = if let Some(index) = config_index {
                    let attr = item_mod.attrs.remove(index);
                    match attr.meta {
                        syn::Meta::List(list) => parse_config_tokens(list.tokens)?,
                        syn::Meta::Path(_) => MacroConfig::default(),
                        _ => return Err("expected #[inline_proc(...)]".into()),
                    }
                } else {
                    MacroConfig::default()
                };
                definitions.push(module_definition(
                    item_mod,
                    source_path,
                    module_dir,
                    config,
                )?);
            }
            _ => {}
        }
    }
    Ok(())
}

fn module_definition(
    mut item_mod: ItemMod,
    declaration_source: &Path,
    module_dir: &Path,
    config: MacroConfig,
) -> Result<Definition> {
    item_mod.attrs.retain(|attr| !is_tag_attr(attr));
    let key = definition_key(declaration_source, &item_mod.ident);
    let (file_attrs, mut items) = if let Some((_, items)) = item_mod.content {
        let nested_dir = module_dir.join(item_mod.ident.to_string());
        let mut items = items;
        absolutize_external_modules(&mut items, &nested_dir)?;
        (Vec::new(), items)
    } else {
        let source_path = resolve_declared_module(module_dir, &item_mod.ident, &item_mod.attrs)?;
        load_module_file(&source_path)?
    };

    strip_cfg_on_entry_functions(&mut items);
    if !items.iter().any(is_public_function) {
        return Err(format!(
            "tagged module `{}` has no public macro functions",
            item_mod.ident
        )
        .into());
    }
    Ok(Definition {
        key,
        config,
        body: DefinitionBody::Module { file_attrs, items },
    })
}

fn render_proc_macro_source(definition: &Definition) -> Result<String> {
    let mut entries = Vec::new();
    let (crate_attrs, implementation) = match &definition.body {
        DefinitionBody::Function(function) => {
            let mut function = function.as_ref().clone();
            let name = function.sig.ident.clone();
            function.vis = syn::parse_quote!(pub(super));
            entries.push(Entry {
                public_name: name.clone(),
                implementation: quote!(__inline_proc_implementation::#name),
            });
            (
                Vec::new(),
                quote! {
                    mod __inline_proc_implementation {
                        use super::*;
                        #function
                    }
                },
            )
        }
        DefinitionBody::Module { file_attrs, items } => {
            let mut items = items.clone();
            for item in &mut items {
                if let Item::Fn(function) = item
                    && matches!(function.vis, Visibility::Public(_))
                {
                    let public_name = function.sig.ident.clone();
                    let implementation_name = format_ident!("__inline_proc_impl_{public_name}");
                    function.sig.ident = implementation_name.clone();
                    function.vis = Visibility::Inherited;
                    entries.push(Entry {
                        public_name,
                        implementation: quote!(#implementation_name),
                    });
                } else {
                    privatize_root_item(item);
                }
            }
            (file_attrs.clone(), quote! { #(#items)* })
        }
    };

    let wrappers = entries.iter().map(|entry| {
        let name = &entry.public_name;
        let implementation = &entry.implementation;
        quote! {
            #[proc_macro]
            pub fn #name(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
                let input: TokenStream = input.into();
                match __inline_proc_runtime::TokenStreamInto::convert_token_stream(input) {
                    Ok(value) => {
                        __inline_proc_runtime::IntoTokenStream::into_token_stream(
                            #implementation(value)
                        ).into()
                    }
                    Err(error) => error.to_compile_error().into(),
                }
            }
        }
    });

    Ok(quote! {
        #(#crate_attrs)*
        #![allow(unused_imports, dead_code)]
        extern crate proc_macro;
        #[allow(unused_imports)]
        use __inline_proc_runtime::prelude::*;

        mod __inline_proc_runtime {
            use proc_macro2::TokenStream;
            use syn::parse::Parser as _;

            pub trait TokenStreamInto<T> {
                fn convert_token_stream(self) -> syn::Result<T>;
            }

            impl<T: syn::parse::Parse> TokenStreamInto<T> for TokenStream {
                fn convert_token_stream(self) -> syn::Result<T> {
                    T::parse.parse2(self)
                }
            }

            pub trait IntoTokenStream {
                fn into_token_stream(self) -> TokenStream;
            }

            impl IntoTokenStream for TokenStream {
                fn into_token_stream(self) -> TokenStream {
                    self
                }
            }

            impl IntoTokenStream for String {
                fn into_token_stream(self) -> TokenStream {
                    self.parse().unwrap_or_else(|error| {
                        let message = format!("failed to parse macro output as tokens: {error}");
                        syn::Error::new(proc_macro2::Span::call_site(), message)
                            .into_compile_error()
                    })
                }
            }

            impl IntoTokenStream for () {
                fn into_token_stream(self) -> TokenStream {
                    TokenStream::new()
                }
            }

            pub mod prelude {
                pub use proc_macro2::*;
                pub use quote::*;
                pub use std::str::FromStr;
            }
        }

        #implementation
        #(#wrappers)*
    }
    .to_string())
}

fn definition_entries(definition: &Definition) -> Vec<String> {
    match &definition.body {
        DefinitionBody::Function(function) => vec![function.sig.ident.to_string()],
        DefinitionBody::Module { items, .. } => items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(function) if matches!(function.vis, Visibility::Public(_)) => {
                    Some(function.sig.ident.to_string())
                }
                _ => None,
            })
            .collect(),
    }
}

fn privatize_root_item(item: &mut Item) {
    let visibility = match item {
        Item::Const(item) => Some(&mut item.vis),
        Item::Enum(item) => Some(&mut item.vis),
        Item::ExternCrate(item) => Some(&mut item.vis),
        Item::Fn(item) => Some(&mut item.vis),
        Item::Mod(item) => Some(&mut item.vis),
        Item::Static(item) => Some(&mut item.vis),
        Item::Struct(item) => Some(&mut item.vis),
        Item::Trait(item) => Some(&mut item.vis),
        Item::TraitAlias(item) => Some(&mut item.vis),
        Item::Type(item) => Some(&mut item.vis),
        Item::Union(item) => Some(&mut item.vis),
        Item::Use(item) => Some(&mut item.vis),
        _ => None,
    };
    if let Some(visibility) = visibility
        && matches!(visibility, Visibility::Public(_))
    {
        *visibility = Visibility::Inherited;
    }
}

fn parse_config_tokens(tokens: TokenStream) -> Result<MacroConfig> {
    if tokens.is_empty() {
        return Ok(MacroConfig::default());
    }
    let parser = syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated;
    let metas = syn::parse::Parser::parse2(parser, tokens)?;
    let mut config = MacroConfig::default();
    for meta in metas {
        match meta {
            syn::Meta::Path(path) if path.is_ident("strict_dependencies") => {
                config.strict_dependencies = true;
            }
            syn::Meta::NameValue(value) if value.path.is_ident("dependencies") => {
                let syn::Expr::Array(array) = value.value else {
                    return Err("dependencies must be an array of strings".into());
                };
                for element in array.elems {
                    let syn::Expr::Lit(expr) = element else {
                        return Err("dependency name must be a string literal".into());
                    };
                    let syn::Lit::Str(name) = expr.lit else {
                        return Err("dependency name must be a string literal".into());
                    };
                    config.dependencies.insert(name.value());
                }
            }
            unknown => {
                return Err(format!(
                    "unsupported inline-proc configuration: {}",
                    quote!(#unknown)
                )
                .into());
            }
        }
    }
    Ok(config)
}

fn config_from_attr(attr: &Attribute) -> Result<MacroConfig> {
    match &attr.meta {
        syn::Meta::Path(_) => Ok(MacroConfig::default()),
        syn::Meta::List(list) => parse_config_tokens(list.tokens.clone()),
        syn::Meta::NameValue(_) => Err("expected #[inline_proc::proc_macro(...)]".into()),
    }
}

fn render_dependencies(
    manifest_path: &Path,
    workspace_manifest_path: &Path,
    config: &MacroConfig,
) -> Result<String> {
    let manifest: toml::Value = toml::from_str(&fs::read_to_string(manifest_path)?)?;
    let workspace_manifest: toml::Value = if workspace_manifest_path.exists() {
        toml::from_str(&fs::read_to_string(workspace_manifest_path)?)?
    } else {
        toml::Value::Table(Default::default())
    };
    let manifest_dir = manifest_path.parent().ok_or("manifest has no parent")?;
    let workspace_dir = workspace_manifest_path
        .parent()
        .ok_or("workspace manifest has no parent")?;
    let dev = dependency_table(&manifest, "dev-dependencies");
    let normal = dependency_table(&manifest, "dependencies");
    let workspace = workspace_manifest
        .get("workspace")
        .and_then(|value| value.get("dependencies"))
        .and_then(toml::Value::as_table);

    let mut selected = BTreeMap::<String, (toml::Value, &Path)>::new();
    if !config.strict_dependencies
        && let Some(dev) = dev
    {
        for (name, value) in dev {
            if !is_inline_proc_dependency(name) {
                selected.insert(name.clone(), (value.clone(), manifest_dir));
            }
        }
    }
    for name in &config.dependencies {
        if let Some(value) = dev.and_then(|table| table.get(name)) {
            selected.insert(name.clone(), (value.clone(), manifest_dir));
        } else if let Some(value) = normal.and_then(|table| table.get(name)) {
            selected.insert(name.clone(), (value.clone(), manifest_dir));
        } else if let Some(value) = workspace.and_then(|table| table.get(name)) {
            selected.insert(name.clone(), (value.clone(), workspace_dir));
        } else {
            return Err(format!("macro dependency `{name}` was not found in Cargo.toml").into());
        }
    }

    selected
        .entry("proc-macro2".to_owned())
        .or_insert_with(|| (toml::Value::String("1.0".to_owned()), manifest_dir));
    selected
        .entry("quote".to_owned())
        .or_insert_with(|| (toml::Value::String("1.0".to_owned()), manifest_dir));
    selected.entry("syn".to_owned()).or_insert_with(|| {
        let mut value = toml::map::Map::new();
        value.insert("version".to_owned(), toml::Value::String("2.0".to_owned()));
        value.insert(
            "features".to_owned(),
            toml::Value::Array(vec![toml::Value::String("parsing".to_owned())]),
        );
        (toml::Value::Table(value), manifest_dir)
    });

    let mut lines = Vec::new();
    for (name, (value, base_dir)) in selected {
        let (mut value, path_base) =
            resolve_workspace_dependency(value, base_dir, workspace, workspace_dir, &name)?;
        if let toml::Value::Table(table) = &mut value {
            table.remove("optional");
            table.remove("workspace");
            if let Some(path) = table.get("path").and_then(toml::Value::as_str) {
                let absolute = canonical_or_join(path_base, path);
                table.insert(
                    "path".to_owned(),
                    toml::Value::String(absolute.display().to_string()),
                );
            }
        }
        lines.push(format!("{name} = {value}"));
    }
    Ok(lines.join("\n"))
}

fn resolve_workspace_dependency<'a>(
    value: toml::Value,
    base_dir: &'a Path,
    workspace: Option<&toml::map::Map<String, toml::Value>>,
    workspace_dir: &'a Path,
    name: &str,
) -> Result<(toml::Value, &'a Path)> {
    let uses_workspace = value
        .as_table()
        .is_some_and(|table| table.get("workspace").and_then(toml::Value::as_bool) == Some(true));
    if !uses_workspace {
        return Ok((value, base_dir));
    }
    let mut inherited = workspace
        .and_then(|table| table.get(name))
        .cloned()
        .ok_or_else(|| format!("workspace dependency `{name}` is missing"))?;
    if let (Some(inherited), Some(local)) = (inherited.as_table_mut(), value.as_table()) {
        for (key, value) in local {
            if key != "workspace" {
                inherited.insert(key.clone(), value.clone());
            }
        }
    }
    Ok((inherited, workspace_dir))
}

fn dependency_table<'a>(
    manifest: &'a toml::Value,
    key: &str,
) -> Option<&'a toml::map::Map<String, toml::Value>> {
    manifest.get(key).and_then(toml::Value::as_table)
}

fn package_edition(manifest_path: &Path) -> Result<String> {
    let manifest: toml::Value = toml::from_str(&fs::read_to_string(manifest_path)?)?;
    Ok(manifest
        .get("package")
        .and_then(|package| package.get("edition"))
        .and_then(toml::Value::as_str)
        .unwrap_or("2021")
        .to_owned())
}

fn materialize_crate(
    crate_dir: &Path,
    key: &str,
    edition: &str,
    dependencies: &str,
    source: &str,
) -> Result<()> {
    fs::create_dir_all(crate_dir.join("src"))?;
    let package_name = format!("inline-proc-native-{key}");
    let lib_name = format!("{NATIVE_ALIAS_PREFIX}{key}");
    let manifest = format!(
        "[workspace]\n\n[package]\nname = \"{package_name}\"\nversion = \"0.0.0\"\nedition = \"{edition}\"\npublish = false\n\n[lib]\nname = \"{lib_name}\"\nproc-macro = true\n\n[dependencies]\n{dependencies}\n"
    );
    write_if_changed(&crate_dir.join("Cargo.toml"), manifest.as_bytes())?;
    write_if_changed(&crate_dir.join("src/lib.rs"), source.as_bytes())?;
    Ok(())
}

fn build_proc_macro(
    manifest_path: &Path,
    target_dir: &Path,
    alias: &str,
    toolchain: Option<&str>,
) -> Result<PathBuf> {
    let mut command = Command::new("cargo");
    if let Some(toolchain) = toolchain {
        command.arg(toolchain);
    }
    command
        .arg("build")
        .arg("--manifest-path")
        .arg(manifest_path)
        .arg("--target-dir")
        .arg(target_dir)
        .arg("--message-format=json-render-diagnostics")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env_remove("RUSTC_WRAPPER")
        .env_remove(WRAPPER_MODE)
        .env_remove(REGISTRY_PATH)
        .env_remove(NATIVE_DEFINITIONS);
    let output = command.output()?;
    if !output.status.success() {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if let Ok(message) = serde_json::from_str::<serde_json::Value>(line)
                && let Some(rendered) = message
                    .get("message")
                    .and_then(|value| value.get("rendered"))
                    .and_then(serde_json::Value::as_str)
            {
                eprint!("{rendered}");
            }
        }
        return Err(format!("failed to build {}", manifest_path.display()).into());
    }

    if let Some(path) = find_hashed_proc_macro(target_dir, alias)? {
        return Ok(path);
    }

    for line in String::from_utf8_lossy(&output.stdout).lines().rev() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if message.get("reason").and_then(serde_json::Value::as_str) != Some("compiler-artifact") {
            continue;
        }
        let is_proc_macro = message
            .get("target")
            .and_then(|value| value.get("kind"))
            .and_then(serde_json::Value::as_array)
            .is_some_and(|kinds| kinds.iter().any(|kind| kind.as_str() == Some("proc-macro")));
        if !is_proc_macro {
            continue;
        }
        if let Some(path) = message
            .get("filenames")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(PathBuf::from)
            .find(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| matches!(ext, "so" | "dylib" | "dll"))
            })
        {
            return Ok(path.canonicalize().unwrap_or(path));
        }
    }
    Err("Cargo did not report a proc-macro artifact".into())
}

fn find_hashed_proc_macro(target_dir: &Path, alias: &str) -> Result<Option<PathBuf>> {
    let prefix = format!("lib{alias}-");
    let mut candidates = Vec::new();
    collect_matching_dylibs(target_dir, &prefix, &mut candidates)?;
    candidates.sort_by_key(|path| {
        fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .ok()
    });
    Ok(candidates.pop())
}

fn collect_matching_dylibs(dir: &Path, prefix: &str, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_matching_dylibs(&path, prefix, out)?;
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.starts_with(prefix)
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| matches!(extension, "so" | "dylib" | "dll"))
        {
            out.push(path.canonicalize().unwrap_or(path));
        }
    }
    Ok(())
}

fn load_module_file(path: &Path) -> Result<(Vec<Attribute>, Vec<Item>)> {
    let source = fs::read_to_string(path)?;
    let mut file = syn::parse_file(&source)
        .map_err(|error| format!("failed to parse {}: {error}", path.display()))?;
    let module_dir = module_dir_for_source(path)?;
    absolutize_external_modules(&mut file.items, &module_dir)?;
    Ok((file.attrs, file.items))
}

fn absolutize_external_modules(items: &mut [Item], module_dir: &Path) -> Result<()> {
    for item in items {
        let Item::Mod(item_mod) = item else { continue };
        if let Some((_, content)) = &mut item_mod.content {
            absolutize_external_modules(content, &module_dir.join(item_mod.ident.to_string()))?;
            continue;
        }
        let source_path = resolve_declared_module(module_dir, &item_mod.ident, &item_mod.attrs)?;
        item_mod.attrs.retain(|attr| !attr.path().is_ident("path"));
        let path = syn::LitStr::new(&source_path.display().to_string(), item_mod.ident.span());
        item_mod.attrs.push(syn::parse_quote_spanned! {
            item_mod.ident.span()=> #[path = #path]
        });
    }
    Ok(())
}

fn resolve_declared_module(
    module_dir: &Path,
    ident: &syn::Ident,
    attrs: &[Attribute],
) -> Result<PathBuf> {
    if let Some(attr) = attrs.iter().find(|attr| attr.path().is_ident("path")) {
        let syn::Meta::NameValue(value) = &attr.meta else {
            return Err("expected #[path = \"...\"]".into());
        };
        let syn::Expr::Lit(expr) = &value.value else {
            return Err("expected string literal module path".into());
        };
        let syn::Lit::Str(path) = &expr.lit else {
            return Err("expected string literal module path".into());
        };
        return canonical(&module_dir.join(path.value()));
    }
    let name = ident.to_string();
    let candidates = [
        module_dir.join(format!("{name}.rs")),
        module_dir.join(&name).join("mod.rs"),
    ];
    let found = candidates
        .iter()
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    match found.as_slice() {
        [path] => canonical(path),
        [] => Err(format!(
            "cannot find module `{name}`; tried {} and {}",
            candidates[0].display(),
            candidates[1].display()
        )
        .into()),
        _ => Err(format!("module `{name}` is ambiguous").into()),
    }
}

fn module_dir_for_source(path: &Path) -> Result<PathBuf> {
    let parent = path.parent().ok_or("module source has no parent")?;
    let file_name = path.file_name().and_then(|name| name.to_str());
    if matches!(file_name, Some("lib.rs" | "main.rs" | "mod.rs")) {
        return Ok(parent.to_path_buf());
    }
    let stem = path.file_stem().ok_or("module source has no stem")?;
    Ok(parent.join(stem))
}

fn is_tag_attr(attr: &Attribute) -> bool {
    let segments = attr.path().segments.iter().collect::<Vec<_>>();
    segments.len() >= 2
        && segments
            .first()
            .is_some_and(|segment| segment.ident == "inline_proc")
        && segments
            .last()
            .is_some_and(|segment| segment.ident == "proc_macro")
}

fn is_module_macro(path: &syn::Path) -> bool {
    let segments = path.segments.iter().collect::<Vec<_>>();
    segments.len() >= 2
        && segments
            .first()
            .is_some_and(|segment| segment.ident == "inline_proc")
        && segments
            .last()
            .is_some_and(|segment| segment.ident == "proc_macro_module")
}

fn is_public_function(item: &Item) -> bool {
    matches!(item, Item::Fn(function) if matches!(function.vis, Visibility::Public(_)))
}

fn strip_cfg_on_entry_functions(items: &mut [Item]) {
    for item in items {
        if let Item::Fn(function) = item
            && matches!(function.vis, Visibility::Public(_))
        {
            strip_cfg_attrs(&mut function.attrs);
        }
    }
}

fn strip_cfg_attrs(attrs: &mut Vec<Attribute>) {
    attrs.retain(|attr| !attr.path().is_ident("cfg") && !attr.path().is_ident("cfg_attr"));
}

fn definition_key(path: &Path, ident: &syn::Ident) -> String {
    let start = ident.span().start();
    let mut hasher = blake3::Hasher::new();
    hasher.update(path.display().to_string().as_bytes());
    hasher.update(b"\0");
    hasher.update(start.line.to_string().as_bytes());
    hasher.update(b":");
    // `proc_macro2` reports zero-based columns while the stable
    // `proc_macro::Span::column` API used by the tag reports one-based columns.
    let rustc_column = start.column + 1;
    hasher.update(rustc_column.to_string().as_bytes());
    hasher.update(b":");
    hasher.update(ident.to_string().as_bytes());
    let key = hasher.finalize().to_hex()[..16].to_owned();
    if env::var_os("INLINE_PROC_DEBUG").is_some() {
        eprintln!(
            "inline-proc: definition {ident} = {key} at {}:{}:{}",
            path.display(),
            start.line,
            rustc_column
        );
    }
    key
}

fn content_hash(source: &str, dependencies: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(source.as_bytes());
    hasher.update(b"\0");
    hasher.update(dependencies.as_bytes());
    hasher.finalize().to_hex()[..16].to_owned()
}

fn registry_stamp(registry: &Registry) -> Result<String> {
    let bytes = serde_json::to_vec(registry)?;
    Ok(blake3::hash(&bytes).to_hex()[..16].to_owned())
}

fn add_fingerprint_stamp(command: &mut Command, stamp: &str) {
    let cfg = format!("inline_proc_native_stamp=\"{stamp}\"");
    let check = "cfg(inline_proc_native_stamp,values(any()))";
    if let Some(mut encoded) = env::var_os("CARGO_ENCODED_RUSTFLAGS") {
        encoded.push("\x1f--cfg\x1f");
        encoded.push(&cfg);
        encoded.push("\x1f--check-cfg\x1f");
        encoded.push(check);
        command.env("CARGO_ENCODED_RUSTFLAGS", encoded);
    } else {
        let mut flags = env::var("RUSTFLAGS").unwrap_or_default();
        flags.push_str(&format!(" --cfg {cfg} --check-cfg {check}"));
        command.env("RUSTFLAGS", flags);
    }
}

fn real_rustdoc(toolchain: Option<&str>) -> OsString {
    let mut command = Command::new("rustup");
    command.arg("which");
    if let Some(toolchain) = toolchain {
        command
            .arg("--toolchain")
            .arg(toolchain.trim_start_matches('+'));
    }
    command.arg("rustdoc");
    command
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|path| OsString::from(path.trim()))
        .unwrap_or_else(|| OsString::from("rustdoc"))
}

fn canonical(path: &Path) -> Result<PathBuf> {
    Ok(path.canonicalize()?)
}

fn canonical_or_join(base: &Path, path: &str) -> PathBuf {
    let path = base.join(path);
    path.canonicalize().unwrap_or(path)
}

fn is_inline_proc_dependency(name: &str) -> bool {
    matches!(name, "inline-proc" | "inline_proc")
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<()> {
    if fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    fs::write(path, bytes)?;
    Ok(())
}
