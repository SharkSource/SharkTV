//! Versão nova publicada no GitHub: consulta, download conferido e instalação.

use crate::dados;
use crate::formato::Fonte;
use crate::rede::{self, Arquivo, falha};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

pub const ATUAL: &str = env!("CARGO_PKG_VERSION");
/// Fixos: nenhum endereço que venha na resposta é aberto.
pub const PAGINA: &str = "https://github.com/SharkSource/SharkTV/releases/latest";
const CONSULTA: &str = "https://api.github.com/repos/SharkSource/SharkTV/releases/latest";
const ARQUIVOS: &str = "https://github.com/SharkSource/SharkTV/releases/download";
const TAMANHO_MAXIMO: u64 = 500 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Nova {
    pub versao: String,
    /// `None` quando a publicação não traz um instalador que dê para conferir.
    instalador: Option<Instalador>,
}

#[derive(Clone, Debug, PartialEq)]
struct Instalador {
    tamanho: u64,
    /// SHA-256 em hexadecimal, calculado pelo GitHub quando o arquivo foi enviado.
    soma: String,
}

#[derive(Deserialize)]
struct Publicada {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Anexo>,
}

#[derive(Deserialize)]
struct Anexo {
    name: String,
    size: u64,
    digest: Option<String>,
}

/// A versão publicada, se for mais nova que esta. Espera a rede: chame fora da thread da janela.
pub fn procurar() -> io::Result<Option<Nova>> {
    let t = rede::texto_com(CONSULTA, &[("Accept", "application/vnd.github+json")])?;
    comparar(ATUAL, &t).ok_or_else(|| falha("o GitHub deu uma resposta inesperada"))
}

/// `None` quando a resposta não é a de uma versão publicada.
fn comparar(atual: &str, resposta: &str) -> Option<Option<Nova>> {
    let p: Publicada = serde_json::from_str(resposta).ok()?;
    let n = numeros(&p.tag_name)?;
    if n <= numeros(atual)? {
        return Some(None);
    }
    let versao = format!("{}.{}.{}", n[0], n[1], n[2]);
    let nome = nome_do_instalador(&versao);
    let instalador = p.assets.into_iter().find(|a| a.name == nome).and_then(|a| {
        let soma = a.digest?.strip_prefix("sha256:")?.to_ascii_lowercase();
        let vale =
            soma.len() == 64 && soma.bytes().all(|b| b.is_ascii_hexdigit()) && (1..=TAMANHO_MAXIMO).contains(&a.size);
        vale.then_some(Instalador { tamanho: a.size, soma })
    });
    Some(Some(Nova { versao, instalador }))
}

fn numeros(t: &str) -> Option<[u32; 3]> {
    let mut n = t.strip_prefix('v').unwrap_or(t).split('.').map(|p| p.parse().ok());
    let v = [n.next()??, n.next()??, n.next()??];
    n.next().is_none().then_some(v)
}

fn nome_do_instalador(versao: &str) -> String {
    format!("sharktv-{versao}-instalador.exe")
}

/// Só a cópia posta pelo instalador se atualiza; a do zip e a de desenvolvimento, não.
fn instalado() -> bool {
    env::current_exe().is_ok_and(|e| e.with_file_name("unins000.exe").is_file())
}

fn pasta() -> PathBuf {
    dados::pasta().join("atualizacao")
}

/// Apaga o instalador da última atualização, que já foi usado.
pub fn limpar() {
    _ = fs::remove_dir_all(pasta());
}

impl Nova {
    /// Se dá para instalar daqui mesmo; senão, o caminho é a página de download.
    pub fn instalavel(&self) -> bool {
        self.instalador.is_some() && instalado()
    }

    /// Baixa e confere o instalador. `andamento` recebe a porcentagem a cada mudança.
    pub fn baixar(&self, andamento: impl FnMut(u8)) -> io::Result<PathBuf> {
        let i = self
            .instalador
            .as_ref()
            .ok_or_else(|| falha("esta versão não tem instalador"))?;
        let nome = nome_do_instalador(&self.versao);
        let url = format!("{ARQUIVOS}/v{}/{nome}", self.versao);
        // Pasta só do app e vazia: o instalador não encontra nada ao lado dele.
        limpar();
        fs::create_dir_all(pasta())?;
        let destino = pasta().join(nome);
        let r = guardar(Arquivo::novo(Fonte::nova(&url), i.tamanho), i, &destino, andamento);
        if r.is_err() {
            limpar();
        }
        r.map(|()| destino)
    }
}

fn guardar(mut de: impl Read, i: &Instalador, destino: &Path, mut andamento: impl FnMut(u8)) -> io::Result<()> {
    let mut arquivo = fs::File::create(destino)?;
    let mut soma = Sha256::new();
    let mut bloco = vec![0; 64 * 1024];
    let (mut lidos, mut antes) = (0, 0);
    loop {
        let n = de.read(&mut bloco)?;
        if n == 0 {
            break;
        }
        soma.update(&bloco[..n]);
        arquivo.write_all(&bloco[..n])?;
        lidos += n as u64;
        let agora = (lidos * 100 / i.tamanho).min(100) as u8;
        if agora != antes {
            antes = agora;
            andamento(agora);
        }
    }
    arquivo.sync_all()?;
    let soma: String = soma.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if lidos != i.tamanho || soma != i.soma {
        return Err(falha("o arquivo baixado não confere com o publicado"));
    }
    Ok(())
}

/// Abre o instalador, que fecha o app, troca os arquivos e o abre de novo.
pub fn instalar(instalador: &Path) -> io::Result<()> {
    Command::new(instalador)
        .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/ABRIR=1"])
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod testes {
    use super::*;

    const SOMA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"; // de "abc"

    fn resposta(tag: &str, nome: &str, digest: &str) -> String {
        format!(r#"{{"tag_name":"{tag}","html_url":"x","assets":[{{"name":"{nome}","size":3,"digest":{digest}}}]}}"#)
    }

    #[test]
    fn compara_versoes_como_numeros() {
        let r = |atual, tag: &str| comparar(atual, &resposta(tag, "x", "null")).map(|n| n.map(|n| n.versao));
        assert_eq!(r("0.9.0", "v0.10.0"), Some(Some("0.10.0".into())));
        assert_eq!(r("0.2.0", "v0.2.0"), Some(None));
        assert_eq!(r("0.2.1", "v0.2.0"), Some(None));
        for t in ["v1", "v1.2", "v1.2.3.4", "v1.2.3-beta", "../9.9.9", ""] {
            assert_eq!(r("0.1.0", t), None, "{t}");
        }
        assert_eq!(comparar("0.1.0", "<html>"), None);
        assert!(numeros(ATUAL).is_some());
    }

    #[test]
    fn so_aceita_instalador_com_soma() {
        let tem = |nome: &str, digest: &str| {
            let n = comparar("0.1.0", &resposta("v0.2.0", nome, digest)).unwrap().unwrap();
            n.instalador.is_some()
        };
        let certo = "sharktv-0.2.0-instalador.exe";
        assert!(tem(certo, &format!("\"sha256:{SOMA}\"")));
        assert!(!tem("sharktv-0.3.0-instalador.exe", &format!("\"sha256:{SOMA}\"")));
        assert!(!tem(certo, "null"));
        assert!(!tem(certo, "\"sha256:abc\""));
        assert!(!tem(certo, &format!("\"sha512:{SOMA}\"")));
    }

    #[test]
    fn recusa_arquivo_diferente_do_publicado() {
        let destino = env::temp_dir().join(format!("sharktv-atualizacao-{}", std::process::id()));
        let i = Instalador {
            tamanho: 3,
            soma: SOMA.into(),
        };
        let mut partes = Vec::new();
        assert!(guardar(&b"abc"[..], &i, &destino, |p| partes.push(p)).is_ok());
        assert_eq!(partes, [100]);
        assert_eq!(fs::read(&destino).unwrap(), b"abc");
        for errado in [&b"abd"[..], b"ab", b"abcd", b""] {
            assert!(guardar(errado, &i, &destino, |_| ()).is_err());
        }
        fs::remove_file(destino).unwrap();
    }
}
