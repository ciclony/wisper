//! Compila a libopus oficial (third_party/opus, ponto flutuante, sem DNN) com o
//! compilador C que o Rust já usa — sem exigir CMake. A lista de fontes vem dos próprios
//! arquivos .mk da libopus. Em x86-64 inclui as rotinas SSE4.1/AVX2, escolhidas em tempo
//! de execução conforme o processador (como a configuração oficial da libopus faz).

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

    let x86_64 = std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let base = |files: &[String]| {
        let mut b = cc::Build::new();
        b.files(files.iter().map(|f| dir.join(f)))
            .include(dir.join("include"))
            .include(dir.join("celt"))
            .include(dir.join("silk"))
            .include(dir.join("silk/float"))
            .include(dir.join("src"))
            .include(dir)
            .define("OPUS_BUILD", None)
            .define("USE_ALLOCA", None)
            .define("HAVE_LRINT", "1")
            .define("HAVE_LRINTF", "1")
            .define("PACKAGE_VERSION", format!("\"{version}\"").as_str())
            .warnings(false)
            .opt_level(2);
        if x86_64 {
            // SSE e SSE2 sempre existem em x86-64; SSE4.1 e AVX2 dependem do processador.
            for d in [
                "OPUS_HAVE_RTCD",
                "CPU_INFO_BY_C",
                "OPUS_X86_MAY_HAVE_SSE",
                "OPUS_X86_PRESUME_SSE",
                "OPUS_X86_MAY_HAVE_SSE2",
                "OPUS_X86_PRESUME_SSE2",
                "OPUS_X86_MAY_HAVE_SSE4_1",
                "OPUS_X86_MAY_HAVE_AVX2",
            ] {
                b.define(d, None);
            }
        }
        b
    };

    if x86_64 {
        let list = |groups: &[(&str, &str)]| -> Vec<String> {
            groups.iter().flat_map(|(mk, var)| sources(dir, mk, var)).collect()
        };
        files.extend(list(&[
            ("celt_sources.mk", "CELT_SOURCES_X86_RTCD"),
            ("celt_sources.mk", "CELT_SOURCES_SSE"),
            ("celt_sources.mk", "CELT_SOURCES_SSE2"),
            ("silk_sources.mk", "SILK_SOURCES_X86_RTCD"),
        ]));
        let sse41 = list(&[("celt_sources.mk", "CELT_SOURCES_SSE4_1"), ("silk_sources.mk", "SILK_SOURCES_SSE4_1")]);
        let avx2 = list(&[
            ("celt_sources.mk", "CELT_SOURCES_AVX2"),
            ("silk_sources.mk", "SILK_SOURCES_AVX2"),
            ("silk_sources.mk", "SILK_SOURCES_FLOAT_AVX2"),
        ]);
        // Cada grupo com as instruções do seu conjunto; só são chamados se a CPU tiver.
        let mut b = base(&sse41);
        if !msvc {
            b.flag("-msse4.1");
        }
        b.compile("opus_sse41");
        let mut b = base(&avx2);
        if msvc {
            b.flag("/arch:AVX2");
        } else {
            b.flag("-mavx2").flag("-mfma");
        }
        b.compile("opus_avx2");
    }
    base(&files).compile("opus");
}
