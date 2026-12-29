//! Atualização pelo GitHub. Dá para desligar.
//!
//! Uma vez por dia, o app abre outro processo dele mesmo, sem janela, que procura a versão nova, baixa o instalador e
//! confere a soma. Esse ajudante espera o app fechar e só então instala: nada é interrompido. Nas configurações dá
//! para fazer o mesmo na hora.
//!
//! O arquivo é quase igual em todos os SharkApps; o que muda está em "Deste app".
//!
//! SAFETY: as chamadas ao Windows deste arquivo usam alças que `Alca` e `Conexao` mantêm abertas durante a chamada e
//! ponteiros para variáveis locais, com o tamanho certo ao lado.

use crate::dados;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{env, fs, thread};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, OpenProcess, PROCESS_SYNCHRONIZE, SetEvent, WaitForMultipleObjects,
    WaitForSingleObject,
};
use windows::core::{HSTRING, PCWSTR, w};

/* ---------- Deste app ---------- */

/// Fixos: nenhum endereço que venha na resposta é aberto.
pub const PAGINA: &str = "https://github.com/SharkSource/SharkTV/releases/latest";
const REPOSITORIO: &str = "SharkSource/SharkTV";
const APP: &str = "SharkTV";
/// O começo do nome do instalador publicado.
const ARQUIVO: &str = "sharktv";

/// Se o usuário deixou o app se atualizar sozinho.
fn ligada() -> bool {
    dados::Dados::abrir().procurar_versao
}

/// Se dá para instalar com tantos processos do app ainda abertos.
fn boa_hora(abertos: usize) -> bool {
    abertos == 0
}

/// Em milissegundos, até olhar de novo se nada fechar. Aqui, dorme até fechar.
const ESPERA: u32 = u32::MAX;

/// Se há uma versão baixada esperando. Perto do relógio o app não fecha nunca, e o ajudante esperaria para sempre: a
/// janela é que sabe a hora, e chama `trocar_escondido`.
pub fn espera_a_vez() -> bool {
    baixada().is_some_and(|v| tentativas(&v) < TENTATIVAS)
}

/// Instala sem mostrar nada e volta para perto do relógio. Espera a rede: chame fora da thread da janela.
pub fn trocar_escondido() -> io::Result<()> {
    let Some(n) = procurar()?.filter(Nova::instalavel) else {
        return Ok(());
    };
    // Confere a soma de novo; só baixa outra vez se saiu uma versão mais nova.
    let instalador = n.baixar(|_| ())?;
    Parar::pedir();
    entregar(&n, &instalador, true)
}

/* ---------- Igual em todos ---------- */

pub const ATUAL: &str = env!("CARGO_PKG_VERSION");
const ARGUMENTO: &str = "--atualizar";
const TAMANHO_MAXIMO: u64 = 500 * 1024 * 1024;
const DIA: Duration = Duration::from_secs(24 * 60 * 60);
/// De quanto em quanto tempo um app aberto confere se já passou um dia.
const RONDA: Duration = Duration::from_secs(6 * 60 * 60);
/// Quanto tempo o app fica fechado antes de o instalador entrar: quem fecha uma janela costuma abrir outra logo.
const CALMA: Duration = Duration::from_secs(20);
/// Um instalador que falha não é tentado para sempre.
const TENTATIVAS: u8 = 3;

/// A primeira coisa do `main`. `true` quando este processo não deve abrir janela: ou é o ajudante da atualização, ou o
/// app está sendo trocado neste instante e o instalador vai abri-lo em seguida.
pub fn comecar() -> bool {
    if env::args_os().nth(1).is_some_and(|a| a == ARGUMENTO) {
        if let Err(e) = atualizar_sozinho() {
            eprintln!("a atualização não foi feita: {e}");
        }
        return true;
    }
    if instalando() {
        _ = pedir_para_reabrir();
        return true;
    }
    false
}

/// Enquanto o app estiver aberto, chama o ajudante uma vez por dia.
pub fn vigiar() {
    if !instalado() {
        return;
    }
    thread::spawn(|| {
        loop {
            if ligada() && na_hora() {
                _ = env::current_exe().and_then(|e| executar(&e, &[ARGUMENTO]));
            }
            thread::sleep(RONDA);
        }
    });
}

/// Não herda a pasta atual, que ficaria presa enquanto o outro processo vivesse.
fn executar(programa: &Path, argumentos: &[&str]) -> io::Result<()> {
    Command::new(programa)
        .args(argumentos)
        .current_dir(env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

/// Só a cópia posta pelo instalador se atualiza; a do zip e a de desenvolvimento, não.
pub fn instalado() -> bool {
    env::current_exe().is_ok_and(|e| e.with_file_name("unins000.exe").is_file())
}

/* ---------- O ajudante ---------- */

fn atualizar_sozinho() -> io::Result<()> {
    let Some(parar) = Parar::novo() else {
        return Ok(()); // já há um ajudante trabalhando
    };
    let nova = procurar()?;
    let Some(n) = nova.filter(Nova::instalavel) else {
        // Em dia: o instalador da última atualização já foi usado.
        limpar();
        return marcar_consulta();
    };
    marcar_consulta()?;
    if tentativas(&n.versao) >= TENTATIVAS {
        return Ok(());
    }
    n.baixar(|_| {
        if parar.pedido(Duration::ZERO) {
            std::process::exit(0);
        }
    })?;
    // O usuário pode ter desligado, ou atualizado pelas configurações, enquanto o app estava aberto.
    if let Some(abertos) = esperar_a_hora(&parar)
        && ligada()
    {
        // Podem ter passado dias: confere o arquivo de novo antes de rodá-lo.
        let instalador = n.baixar(|_| ())?;
        entregar(&n, &instalador, abertos > 0)?;
    }
    Ok(())
}

/// Passa a vez ao instalador, sem mostrar nada. Quem estava só na bandeja volta para lá.
fn entregar(n: &Nova, instalador: &Path, bandeja: bool) -> io::Result<()> {
    let vez = tentativas(&n.versao) + 1;
    fs::write(pasta().join("tentativas"), format!("{} {vez}", n.versao))?;
    let depois = if bandeja { "/ABRIR=bandeja" } else { "/ABRIR=0" };
    executar(instalador, &["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", depois])
}

/// Quantos processos do app continuam abertos, ou `None` se alguém pediu para o ajudante parar.
fn esperar_a_hora(parar: &Parar) -> Option<usize> {
    loop {
        if parar.pedido(CALMA) {
            return None;
        }
        let abertos = outros_abertos();
        if boa_hora(abertos.len()) {
            return Some(abertos.len());
        }
        // Dorme até um deles fechar, sem ficar conferindo.
        let esperados: Vec<_> = [&parar.0].into_iter().chain(abertos.first()).map(|a| a.0).collect();
        if unsafe { WaitForMultipleObjects(&esperados, false, ESPERA) } == WAIT_OBJECT_0 {
            return None;
        }
    }
}

/// Os processos deste app, fora este. Vale o nome do executável, que é por onde o instalador os fecha.
fn outros_abertos() -> Vec<Alca> {
    let Some(nome) = env::current_exe()
        .ok()
        .and_then(|e| Some(e.file_name()?.to_string_lossy().to_lowercase()))
    else {
        return Vec::new();
    };
    let mut achados = Vec::new();
    unsafe {
        let Ok(lista) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map(Alca) else {
            return achados;
        };
        let mut p = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ha = Process32FirstW(lista.0, &mut p).is_ok();
        while ha {
            let fim = p.szExeFile.iter().position(|c| *c == 0).unwrap_or(p.szExeFile.len());
            let igual = String::from_utf16_lossy(&p.szExeFile[..fim]).to_lowercase() == nome;
            if igual
                && p.th32ProcessID != std::process::id()
                && let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, p.th32ProcessID)
            {
                achados.push(Alca(h));
            }
            ha = Process32NextW(lista.0, &mut p).is_ok();
        }
    }
    achados
}

/// Existe enquanto o ajudante trabalha: garante que haja um só e recebe o pedido para ele sair.
struct Parar(Alca);

impl Parar {
    fn nome() -> HSTRING {
        format!(r"Local\{APP}.Atualizacao").into()
    }

    fn novo() -> Option<Self> {
        let nome = Self::nome();
        unsafe {
            let h = Alca(CreateEventW(None, true, false, &nome).ok()?);
            (GetLastError() != ERROR_ALREADY_EXISTS).then_some(Self(h))
        }
    }

    /// Espera até `prazo` por um pedido para parar.
    fn pedido(&self, prazo: Duration) -> bool {
        unsafe { WaitForSingleObject(self.0.0, prazo.as_millis() as u32) == WAIT_OBJECT_0 }
    }

    fn pedir() {
        unsafe {
            if let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, &Self::nome()).map(Alca) {
                _ = SetEvent(h.0);
            }
        }
    }
}

struct Alca(HANDLE);

impl Drop for Alca {
    fn drop(&mut self) {
        _ = unsafe { CloseHandle(self.0) };
    }
}

/// O instalador põe este aviso enquanto troca os arquivos. Um aviso velho é de um instalador que caiu.
fn instalando() -> bool {
    fs::metadata(pasta().join("instalando"))
        .and_then(|m| m.modified())
        .is_ok_and(|m| m.elapsed().is_ok_and(|t| t < Duration::from_secs(120)))
}

/// Deixa para o instalador o que era para abrir.
fn pedir_para_reabrir() -> io::Result<()> {
    let argumentos: Vec<_> = env::args().skip(1).map(|a| entre_aspas(&a)).collect();
    fs::create_dir_all(pasta())?;
    fs::write(pasta().join("reabrir"), argumentos.join(" "))
}

fn entre_aspas(a: &str) -> String {
    if a.contains([' ', '\t']) {
        // Uma barra no fim anularia as aspas.
        let barras = a.len() - a.trim_end_matches('\\').len();
        format!("\"{a}{}\"", "\\".repeat(barras))
    } else {
        a.into()
    }
}

fn pasta() -> PathBuf {
    dados::pasta().join("atualizacao")
}

fn limpar() {
    _ = fs::remove_dir_all(pasta());
}

fn marcar_consulta() -> io::Result<()> {
    fs::create_dir_all(pasta())?;
    fs::write(pasta().join("consulta"), ATUAL)
}

/// Passou um dia desde a última consulta, ou ficou um instalador por usar.
fn na_hora() -> bool {
    let recente = fs::metadata(pasta().join("consulta"))
        .and_then(|m| m.modified())
        .is_ok_and(|m| m.elapsed().is_ok_and(|t| t < DIA));
    !recente || baixada().is_some()
}

/// A versão que já foi baixada e espera o app fechar.
pub fn baixada() -> Option<String> {
    let (antes, depois) = (format!("{ARQUIVO}-"), "-instalador.exe");
    fs::read_dir(pasta()).ok()?.flatten().find_map(|a| {
        let nome = a.file_name().into_string().ok()?;
        Some(nome.strip_prefix(&antes)?.strip_suffix(depois)?.to_string())
    })
}

/// Quantas vezes esta versão já foi mandada instalar.
fn tentativas(versao: &str) -> u8 {
    fs::read_to_string(pasta().join("tentativas"))
        .ok()
        .and_then(|t| {
            let (v, n) = t.split_once(' ')?;
            (v == versao).then(|| n.trim().parse().unwrap_or(TENTATIVAS))
        })
        .unwrap_or(0)
}

/* ---------- A versão publicada ---------- */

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
    let mut t = Vec::new();
    pedir("api.github.com", &format!("/repos/{REPOSITORIO}/releases/latest"))?
        .take(1 << 20)
        .read_to_end(&mut t)?;
    comparar(ATUAL, &t).ok_or_else(|| io::Error::other("o GitHub deu uma resposta inesperada"))
}

/// `None` quando a resposta não é a de uma versão publicada.
fn comparar(atual: &str, resposta: &[u8]) -> Option<Option<Nova>> {
    let p: Publicada = serde_json::from_slice(resposta).ok()?;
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
    format!("{ARQUIVO}-{versao}-instalador.exe")
}

impl Nova {
    /// Se dá para instalar daqui mesmo; senão, o caminho é a página de download.
    pub fn instalavel(&self) -> bool {
        self.instalador.is_some() && instalado()
    }

    /// Baixa e confere o instalador, se ele ainda não estiver aqui. `andamento` recebe a porcentagem a cada mudança.
    pub fn baixar(&self, andamento: impl FnMut(u8)) -> io::Result<PathBuf> {
        let i = self
            .instalador
            .as_ref()
            .ok_or_else(|| io::Error::other("esta versão não tem instalador"))?;
        let nome = nome_do_instalador(&self.versao);
        let destino = pasta().join(&nome);
        if i.confere(&destino) {
            return Ok(destino);
        }
        fs::create_dir_all(pasta())?;
        // Com nome próprio: o ajudante e a janela podem baixar ao mesmo tempo.
        let parte = pasta().join(format!("{nome}.{}", std::process::id()));
        let caminho = format!("/{REPOSITORIO}/releases/download/v{}/{nome}", self.versao);
        let r = pedir("github.com", &caminho)
            .and_then(|de| guardar(de.take(i.tamanho + 1), i, &parte, andamento))
            .and_then(|()| fs::rename(&parte, &destino));
        if r.is_err() {
            _ = fs::remove_file(&parte);
        }
        r.map(|()| destino)
    }
}

impl Instalador {
    fn confere(&self, arquivo: &Path) -> bool {
        let mut soma = Sha256::new();
        fs::File::open(arquivo).is_ok_and(|mut f| io::copy(&mut f, &mut soma).is_ok_and(|n| n == self.tamanho))
            && em_hexadecimal(soma) == self.soma
    }
}

fn em_hexadecimal(soma: Sha256) -> String {
    soma.finalize().iter().map(|b| format!("{b:02x}")).collect()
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
    if lidos != i.tamanho || em_hexadecimal(soma) != i.soma {
        return Err(io::Error::other("o arquivo baixado não confere com o publicado"));
    }
    Ok(())
}

/// Abre o instalador, que fecha o app, troca os arquivos e o abre de novo.
pub fn instalar(instalador: &Path) -> io::Result<()> {
    Parar::pedir();
    executar(instalador, &["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/ABRIR=1"])
}

/* ---------- O pedido feito nas configurações ---------- */

/// O que a chave das configurações faz.
pub fn explicacao() -> &'static str {
    if instalado() {
        "Procura no GitHub uma vez por dia e instala com o app fechado ou escondido"
    } else {
        "Só funciona na cópia posta pelo instalador, e esta não é"
    }
}

/* ---------- Rede ---------- */

struct Conexao(*mut std::ffi::c_void);

impl Conexao {
    fn nova(p: *mut std::ffi::c_void) -> windows::core::Result<Self> {
        if p.is_null() {
            Err(windows::core::Error::from_thread())
        } else {
            Ok(Self(p))
        }
    }
}

impl Drop for Conexao {
    fn drop(&mut self) {
        _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// O corpo de uma resposta. Os campos se fecham nesta ordem.
struct Resposta {
    pedido: Conexao,
    _servidor: Conexao,
    _sessao: Conexao,
}

impl Read for Resposta {
    fn read(&mut self, bloco: &mut [u8]) -> io::Result<usize> {
        let mut lidos = 0;
        let cabe = bloco.len().min(1 << 20) as u32;
        unsafe { WinHttpReadData(self.pedido.0, bloco.as_mut_ptr().cast(), cabe, &mut lidos) }.map_err(sem_rede)?;
        Ok(lidos as usize)
    }
}

fn sem_rede(e: windows::core::Error) -> io::Error {
    io::Error::other(format!("sem conexão com o GitHub ({:#010x})", e.code().0))
}

/// Um GET por HTTPS, com o proxy do Windows. Segue os desvios, mas nunca para fora do HTTPS.
fn pedir(servidor: &str, caminho: &str) -> io::Result<Resposta> {
    let abrir = || -> windows::core::Result<(Resposta, u32)> {
        unsafe {
            let sessao = Conexao::nova(WinHttpOpen(
                &HSTRING::from(APP),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(sessao.0, 10_000, 10_000, 15_000, 15_000)?;
            let ligacao = Conexao::nova(WinHttpConnect(sessao.0, &HSTRING::from(servidor), 443, 0))?;
            let pedido = Conexao::nova(WinHttpOpenRequest(
                ligacao.0,
                w!("GET"),
                &HSTRING::from(caminho),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ))?;
            WinHttpSendRequest(pedido.0, None, None, 0, 0, 0)?;
            WinHttpReceiveResponse(pedido.0, std::ptr::null_mut())?;
            let (mut codigo, mut tamanho) = (0u32, size_of::<u32>() as u32);
            WinHttpQueryHeaders(
                pedido.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&raw mut codigo).cast()),
                &mut tamanho,
                std::ptr::null_mut(),
            )?;
            let r = Resposta {
                pedido,
                _servidor: ligacao,
                _sessao: sessao,
            };
            Ok((r, codigo))
        }
    };
    match abrir().map_err(sem_rede)? {
        (r, 200) => Ok(r),
        (_, codigo) => Err(io::Error::other(format!("o GitHub respondeu {codigo}"))),
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    const SOMA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"; // de "abc"

    fn resposta(tag: &str, nome: &str, digest: &str) -> Vec<u8> {
        format!(r#"{{"tag_name":"{tag}","html_url":"x","assets":[{{"name":"{nome}","size":3,"digest":{digest}}}]}}"#)
            .into_bytes()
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
        assert_eq!(comparar("0.1.0", b"<html>"), None);
        assert!(numeros(ATUAL).is_some());
    }

    #[test]
    fn so_aceita_instalador_com_soma() {
        let tem = |nome: &str, digest: &str| {
            let n = comparar("0.1.0", &resposta("v0.2.0", nome, digest)).unwrap().unwrap();
            n.instalador.is_some()
        };
        let certo = nome_do_instalador("0.2.0");
        assert!(tem(&certo, &format!("\"sha256:{SOMA}\"")));
        assert!(!tem(&nome_do_instalador("0.3.0"), &format!("\"sha256:{SOMA}\"")));
        assert!(!tem(&certo, "null"));
        assert!(!tem(&certo, "\"sha256:abc\""));
        assert!(!tem(&certo, &format!("\"sha512:{SOMA}\"")));
    }

    #[test]
    fn recusa_arquivo_diferente_do_publicado() {
        let destino = env::temp_dir().join(format!("{ARQUIVO}-atualizacao-{}", std::process::id()));
        let i = Instalador {
            tamanho: 3,
            soma: SOMA.into(),
        };
        assert!(!i.confere(&destino));
        let mut partes = Vec::new();
        assert!(guardar(&b"abc"[..], &i, &destino, |p| partes.push(p)).is_ok());
        assert_eq!(partes, [100]);
        assert!(i.confere(&destino));
        for errado in [&b"abd"[..], b"ab", b"abcd", b""] {
            assert!(guardar(errado, &i, &destino, |_| ()).is_err());
            assert!(!i.confere(&destino));
        }
        fs::remove_file(destino).unwrap();
    }

    #[test]
    fn guarda_o_que_era_para_abrir() {
        assert_eq!(entre_aspas(r"C:\a.jpg"), r"C:\a.jpg");
        assert_eq!(entre_aspas(r"C:\Minhas fotos\a.jpg"), r#""C:\Minhas fotos\a.jpg""#);
        assert_eq!(entre_aspas(r"C:\Minhas fotos\"), r#""C:\Minhas fotos\\""#);
    }

    #[test]
    fn so_um_ajudante_por_vez_e_ele_sabe_parar() {
        let um = Parar::novo().unwrap();
        assert!(Parar::novo().is_none());
        assert!(!um.pedido(Duration::ZERO));
        Parar::pedir();
        assert!(um.pedido(Duration::ZERO));
    }

    /// Usa a rede: `cargo test -- --ignored publicada`.
    #[test]
    #[ignore = "usa a rede"]
    fn publicada_no_github_tem_instalador() {
        let mut t = Vec::new();
        pedir("api.github.com", &format!("/repos/{REPOSITORIO}/releases/latest"))
            .unwrap()
            .read_to_end(&mut t)
            .unwrap();
        let n = comparar("0.0.1", &t).unwrap().unwrap();
        let i = n.instalador.clone().unwrap();
        let destino = env::temp_dir().join(format!("{ARQUIVO}-publicado-{}", std::process::id()));
        let nome = nome_do_instalador(&n.versao);
        let de = pedir(
            "github.com",
            &format!("/{REPOSITORIO}/releases/download/v{}/{nome}", n.versao),
        );
        guardar(de.unwrap(), &i, &destino, |_| ()).unwrap();
        assert!(i.confere(&destino));
        fs::remove_file(destino).unwrap();
    }
}
