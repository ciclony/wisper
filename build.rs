//! Compila a libopus oficial (third_party/opus, ponto flutuante, sem SIMD nem DNN)
//! com o compilador C que o Rust já usa — sem exigir CMake.
//! A lista de fontes vem dos próprios arquivos .mk da libopus.

use std::path::Path;

fn sources(dir: &Path, mk: &str, var: &str) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join(mk)).expect("lista de fontes da libopus").replace("\\\n", " ");
    let prefix = format!("{var} =");
    let line = text.lines().find(|l| l.starts_with(&prefix)).unwrap_or_else(|| panic!("{var} não encontrado em {mk}"));
    line[prefix.len()..].split_whitespace().map(str::to_string).collect()
}

fn main() {
    let dir = Path::new("third_party/opus");
    println!("cargo:rerun-if-changed=third_party/opus");
    println!("cargo:rerun-if-changed=build.rs");

    let mut files = Vec::new();
    for (mk, var) in [
        ("celt_sources.mk", "CELT_SOURCES"),
        ("silk_sources.mk", "SILK_SOURCES"),
        ("silk_sources.mk", "SILK_SOURCES_FLOAT"),
        ("opus_sources.mk", "OPUS_SOURCES"),
        ("opus_sources.mk", "OPUS_SOURCES_FLOAT"),
    ] {
        files.extend(sources(dir, mk, var));
    }

    let version = std::fs::read_to_string(dir.join("package_version")).unwrap_or_default();
    let version = version.trim().trim_start_matches("PACKAGE_VERSION=").trim_matches('"');

    let mut build = cc::Build::new();
    build
        .files(files.iter().map(|f| dir.join(f)))
        .include(dir.join("include"))
        .include(dir.join("celt"))
        .include(dir.join("silk"))
        .include(dir.join("silk/float"))
        .include(dir.join("src"))
        .define("OPUS_BUILD", None)
        .define("USE_ALLOCA", None)
        .define("HAVE_LRINT", "1")
        .define("HAVE_LRINTF", "1")
        .define("PACKAGE_VERSION", format!("\"{version}\"").as_str())
        .warnings(false)
        .opt_level(2);
    build.compile("opus");
}
