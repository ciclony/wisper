//! Linux: "Iniciar com o sistema" pelo portal Background (o sistema pode pedir confirmação).

pub fn set(enabled: bool) {
    crate::linux::rt().spawn(async move {
        let result = ashpd::desktop::background::Background::request()
            .reason("Abrir o Wisper ao entrar, para o atalho de ditado funcionar sempre.")
            .auto_start(enabled)
            .command(["wisper", "--minimized"])
            .send()
            .await
            .and_then(|r| r.response());
        if let Err(e) = result {
            log::warn!("início automático: {e}");
        }
    });
}

/// No Windows aponta a inicialização para outro executável (instalação); aqui não se aplica.
pub fn set_path(exe: Option<&std::path::Path>) {
    set(exe.is_some());
}
