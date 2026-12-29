use slint_build::{CompilerConfiguration, DefaultTranslationContext};

fn main() {
    println!("cargo:rerun-if-changed=../lang");
    let config = CompilerConfiguration::new()
        .with_bundled_translations("../lang")
        .with_default_translation_context(DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("the windows do not compile");

    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        let mut exe = winresource::WindowsResource::new();
        exe.set_icon("package/icon.ico").set("ProductName", "Sidekid").set("FileDescription", "Sidekid");
        exe.compile().expect("the icon does not fit in the program");
    }

    // On Windows the app is one file, so the version for the pc of the child goes inside. Empty in a test build.
    put_inside("SIDEKID_CHILD_APP", "update.bin");
    put_inside("SIDEKID_LICENCES", "licences.txt");
}

/// Makes the file in this variable available to the code under this name.
fn put_inside(variable: &str, name: &str) {
    println!("cargo:rerun-if-env-changed={variable}");
    let bytes = std::env::var(variable).ok().map(|file| {
        println!("cargo:rerun-if-changed={file}");
        std::fs::read(&file).unwrap_or_else(|e| panic!("{variable} cannot be read: {e}"))
    });
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join(name);
    std::fs::write(out, bytes.unwrap_or_default()).expect("no place in OUT_DIR");
}
