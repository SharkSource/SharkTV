//! Avisos na central de notificações do Windows.

use crate::sistema;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager, ToastNotifier};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
use windows_core::{HSTRING, IInspectable, Interface, Ref, Result, w};

const NOME: &str = "SharkSource.SharkTV";

/// Sem instalador próprio da Loja, o Windows só mostra avisos de quem se apresenta no registro.
fn apresentar() {
    let chave = HSTRING::from(format!("Software\\Classes\\AppUserModelId\\{NOME}"));
    let mut campos = vec![(w!("DisplayName"), "SharkTV".to_string())];
    if let Some(i) = sistema::icone_em_arquivo() {
        campos.push((w!("IconUri"), i.to_string_lossy().into_owned()));
    }
    for (campo, valor) in campos {
        let v: Vec<u16> = valor.encode_utf16().chain([0]).collect();
        // SAFETY: os textos terminam em zero e vivem durante a chamada, que só os copia.
        unsafe {
            _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &chave,
                campo,
                REG_SZ.0,
                Some(v.as_ptr().cast()),
                (v.len() * 2) as u32,
            );
        }
    }
}

fn escapar(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    for c in t.chars().filter(|c| !c.is_control()) {
        match c {
            '&' => s.push_str("&amp;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            '"' => s.push_str("&quot;"),
            c => s.push(c),
        }
    }
    s
}

fn texto(titulo: &str, detalhe: &str, botao: Option<&str>) -> String {
    let acao = botao.map_or(String::new(), |b| {
        format!(
            "<actions><action content=\"{}\" arguments=\"sim\"/></actions>",
            escapar(b)
        )
    });
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual>{acao}</toast>",
        escapar(titulo),
        escapar(detalhe)
    )
}

fn mensageiro() -> Result<ToastNotifier> {
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(NOME))
}

/// O usuário pode ter desligado as notificações, de todos os apps ou só deste.
pub fn ligado() -> bool {
    // Um app que nunca mostrou nada ainda não tem configuração própria, e isso não é estar desligado.
    apresentar();
    mensageiro()
        .and_then(|m| m.Setting())
        .is_ok_and(|s| s == NotificationSetting::Enabled)
}

/// `ao` é chamado de outra thread se o usuário clicar.
pub fn mostrar(titulo: &str, detalhe: &str, botao: Option<&str>, ao: impl Fn() + Send + Sync + 'static) -> Result<()> {
    apresentar();
    let x = XmlDocument::new()?;
    x.LoadXml(&HSTRING::from(texto(titulo, detalhe, botao)))?;
    let t = ToastNotification::CreateToastNotification(&x)?;
    t.Activated(&TypedEventHandler::new(
        move |_: Ref<ToastNotification>, _: Ref<IInspectable>| {
            ao();
            Ok(())
        },
    ))?;
    mensageiro()?.Show(&t)?;
    // O Windows só devolve o clique enquanto o aviso existir aqui.
    std::mem::forget(t.cast::<IInspectable>()?);
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn nomes_com_sinais() {
        let t = texto("A & B", "<x> \"y\"\n", Some("Assistir"));
        assert!(t.contains("<text>A &amp; B</text><text>&lt;x&gt; &quot;y&quot;</text>"));
        assert!(t.contains("arguments=\"sim\""));
        let x = XmlDocument::new().unwrap();
        x.LoadXml(&HSTRING::from(t)).unwrap();
    }
}
