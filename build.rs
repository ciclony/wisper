//! Compila a libopus oficial (third_party/opus, ponto flutuante, sem DNN) com o
//! compilador C que o Rust já usa — sem exigir CMake. A lista de fontes vem dos próprios
//! arquivos .mk da libopus. Em x86-64 inclui as rotinas SSE4.1/AVX2, escolhidas em tempo
//! de execução conforme o processador (como a configuração oficial da libopus faz).

use std::path::Path;

#[allow(dead_code)]
#[path = "src/gfx.rs"]
mod gfx;

fn sources(dir: &Path, mk: &str, var: &str) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join(mk)).expect("lista de fontes da libopus").replace("\r\n", "\n").replace("\\\n", " ");
    let prefix = format!("{var} =");
    let line = text.lines().find(|l| l.starts_with(&prefix)).unwrap_or_else(|| panic!("{var} não encontrado em {mk}"));
    line[prefix.len()..].split_whitespace().map(str::to_string).collect()
}

fn main() {
    let dir = Path::new("third_party/opus");
    println!("cargo:rerun-if-changed=third_party/opus");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/gfx.rs");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs/heads");
    let commit = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "dev".into());
    println!("cargo:rustc-env=WISPER_COMMIT={commit}");
    embed_icon();

    // Motor Whisper Vulkan (AMD/Intel), baixado pelo tools/package.ps1. Sem ele, fica vazio
    // e o Whisper local usa o processador nessas placas.
    let vulkan = Path::new("target/engines/whisper-vulkan-x64.zip");
    println!("cargo:rerun-if-changed={}", vulkan.display());
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("whisper-vulkan.zip");
    if std::fs::copy(vulkan, &out).is_err() {
        std::fs::write(&out, []).unwrap();
    }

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

/// Ícone do executável (atalho, Explorer, "Aplicativos instalados"), desenhado pelo mesmo
/// código do ícone da janela. Vai num arquivo .res montado aqui e entregue ao linker,
/// sem depender do rc.exe do Windows SDK.
fn embed_icon() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    let sizes = [16usize, 20, 24, 32, 40, 48, 64, 256];
    let mut res = Vec::new();
    // Todo .res começa com uma entrada vazia.
    res_entry(&mut res, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    for (i, &size) in sizes.iter().enumerate() {
        let dib = icon_dib(&gfx::app_icon(size), size);
        let id = i as u16 + 1;
        res_entry(&mut res, RT_ICON, id, &dib);
        let dim = if size >= 256 { 0 } else { size as u8 };
        group.extend_from_slice(&[dim, dim, 0, 0]);
        group.extend_from_slice(&1u16.to_le_bytes()); // planos
        group.extend_from_slice(&32u16.to_le_bytes()); // bits por pixel
        group.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
    }
    res_entry(&mut res, RT_GROUP_ICON, 1, &group);
    res_entry(&mut res, 16, 1, &version_info()); // RT_VERSION
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("wisper-icon.res");
    std::fs::write(&out, res).expect("gravar wisper-icon.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// Imagem de ícone no formato DIB: cabeçalho BMP com altura dobrada, pixels BGRA de baixo
/// para cima e a máscara AND (zerada: a transparência vem do canal alfa).
fn icon_dib(rgba: &[u8], size: usize) -> Vec<u8> {
    let mut d = Vec::new();
    for v in [40u32, size as u32, (size * 2) as u32] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(&1u16.to_le_bytes());
    d.extend_from_slice(&32u16.to_le_bytes());
    for _ in 0..6 {
        d.extend_from_slice(&0u32.to_le_bytes());
    }
    for y in (0..size).rev() {
        for x in 0..size {
            let p = &rgba[(y * size + x) * 4..][..4];
            d.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
    }
    let mask_row = size.div_ceil(32) * 4;
    d.resize(d.len() + mask_row * size, 0);
    d
}

fn res_entry(res: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes()); // tamanho do cabeçalho
    for v in [0xFFFFu16, kind, 0xFFFF, id] {
        res.extend_from_slice(&v.to_le_bytes());
    }
    res.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    let flags: u16 = if kind == 0 { 0 } else { 0x1030 }; // MOVEABLE | PURE | DISCARDABLE
    res.extend_from_slice(&flags.to_le_bytes());
    let lang: u16 = if kind == 0 { 0 } else { 0x0416 }; // pt-BR
    res.extend_from_slice(&lang.to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes()); // Version
    res.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    res.extend_from_slice(data);
    while !res.len().is_multiple_of(4) {
        res.push(0);
    }
}

/// Bloco VS_VERSIONINFO: nome, descrição e versão vistos no Explorer e no Gerenciador de Tarefas.
fn version_info() -> Vec<u8> {
    let part = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    let (major, minor, patch) = (part("CARGO_PKG_VERSION_MAJOR"), part("CARGO_PKG_VERSION_MINOR"), part("CARGO_PKG_VERSION_PATCH"));
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let mut fixed = Vec::new();
    for v in [
        0xFEEF04BDu32,                // assinatura
        0x0001_0000,                  // versão da estrutura
        (major << 16) | minor,        // versão do arquivo
        patch << 16,
        (major << 16) | minor,        // versão do produto
        patch << 16,
        0x3F,                         // máscara de flags
        0,                            // flags
        0x0004_0004,                  // Windows NT, 32 bits
        1,                            // aplicativo
        0,
        0,
        0,
    ] {
        fixed.extend_from_slice(&v.to_le_bytes());
    }
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", "Wisper"),
        ("FileDescription", "Wisper"),
        ("FileVersion", version.as_str()),
        ("InternalName", "wisper"),
        ("OriginalFilename", "wisper.exe"),
        ("ProductName", "Wisper"),
        ("ProductVersion", version.as_str()),
    ]
    .iter()
    .map(|(k, v)| {
        let value = utf16z(v);
        version_node(k, &value, (value.len() / 2) as u16, 1, &[])
    })
    .collect();
    let table = version_node("041604B0", &[], 0, 1, &strings);
    let string_info = version_node("StringFileInfo", &[], 0, 1, &[table]);
    let translation = [0x16u8, 0x04, 0xB0, 0x04];
    let var = version_node("Translation", &translation, 4, 0, &[]);
    let var_info = version_node("VarFileInfo", &[], 0, 1, &[var]);
    version_node("VS_VERSION_INFO", &fixed, fixed.len() as u16, 0, &[string_info, var_info])
}

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect()
}

/// Um nó do VS_VERSIONINFO: tamanho, tamanho do valor, tipo, chave, valor e filhos,
/// cada parte alinhada em 4 bytes.
fn version_node(key: &str, value: &[u8], value_len: u16, kind: u16, children: &[Vec<u8>]) -> Vec<u8> {
    let mut n = vec![0u8; 4];
    n.extend_from_slice(&kind.to_le_bytes());
    n.extend_from_slice(&utf16z(key));
    let pad = |n: &mut Vec<u8>| {
        while !n.len().is_multiple_of(4) {
            n.push(0);
        }
    };
    pad(&mut n);
    n.extend_from_slice(value);
    for c in children {
        pad(&mut n);
        n.extend_from_slice(c);
    }
    let len = n.len() as u16;
    n[0..2].copy_from_slice(&len.to_le_bytes());
    n[2..4].copy_from_slice(&value_len.to_le_bytes());
    n
}
