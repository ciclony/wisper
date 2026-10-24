//! Linux: as chaves de API ficam no chaveiro do sistema (Secret Service, ou o portal de
//! segredos no Flatpak); o settings.json guarda só uma referência ("oo7:<id>").
//! Sem chaveiro disponível, o valor fica no arquivo de configuração, legível só pelo
//! usuário ("plain:"), como fazem outras ferramentas de linha de comando.

use crate::linux::rt;

fn attributes(id: &str) -> [(&'static str, &str); 2] {
    [("application", "wisper"), ("id", id)]
}

async fn keyring() -> Option<oo7::Keyring> {
    let k = oo7::Keyring::new().await.inspect_err(|e| log::warn!("chaveiro indisponível: {e}")).ok()?;
    let _ = k.unlock().await;
    Some(k)
}

pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
    let id: String = crate::linux::random(16).iter().map(|b| format!("{b:02x}")).collect();
    let stored = rt().block_on(async {
        let k = keyring().await?;
        k.create_item("Wisper: chave de API", &attributes(&id), data, true).await.inspect_err(|e| log::warn!("chaveiro: {e}")).ok()
    });
    if stored.is_some() {
        return Some(format!("oo7:{id}").into_bytes());
    }
    // O settings.json é gravado só com permissão do dono (Settings::save).
    log::warn!("sem chaveiro: a chave fica no arquivo de configuração, legível só por este usuário");
    Some([b"plain:", data].concat())
}

pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    if let Some(plain) = data.strip_prefix(b"plain:") {
        return Some(plain.to_vec());
    }
    let id = std::str::from_utf8(data.strip_prefix(b"oo7:")?).ok()?.to_string();
    rt().block_on(async {
        let k = keyring().await?;
        let item = k.search_items(&attributes(&id)).await.ok()?.into_iter().next()?;
        Some(item.secret().await.ok()?.as_bytes().to_vec())
    })
}
