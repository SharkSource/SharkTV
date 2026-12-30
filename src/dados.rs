//! Arquivos do app em `%APPDATA%\SharkTV`, cifrados para o usuário do Windows (DPAPI).

use crate::formato::acervo::TipoTitulo;
use crate::formato::{Fonte, normalizar};
use crate::player::Saida;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, SystemTime};
use std::{env, fs, io};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lista {
    /// Endereços no formato Saimo; o que estiver vazio fica desligado.
    Saimo { canais: String, filmes: String },
    /// Link M3U ou `get.php` de uma conta Xtream.
    Link { nome: String, url: String },
    /// Arquivo M3U do computador.
    Arquivo { nome: String, caminho: PathBuf },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Grupo {
    Canal,
    Radio,
    Titulo(TipoTitulo),
}

impl Grupo {
    /// Série, anime e dorama são o mesmo grupo: o título pode mudar de categoria na lista.
    pub fn mesmo(self, outro: Self) -> bool {
        match (self, outro) {
            (Self::Titulo(a), Self::Titulo(b)) => a.eh_serie() == b.eh_serie(),
            _ => self == outro,
        }
    }
}

/// Filme ou episódio já assistido.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Visto {
    pub serie: bool,
    pub titulo: String,
    pub episodio: Option<(u16, u16)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Legenda {
    /// Escolhida no último vídeo; vale para o próximo que tiver legenda.
    pub ligada: bool,
    /// 0 a 3, da menor para a maior.
    pub tamanho: u8,
    /// 0: branca, 1: amarela, 2: ciano, 3: verde.
    pub cor: u8,
}

impl Default for Legenda {
    fn default() -> Self {
        Self {
            ligada: false,
            tamanho: 1,
            cor: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Favorito {
    pub grupo: Grupo,
    pub nome: String,
    pub ano: String,
    pub capa: Option<String>,
}

/// Onde um filme ou episódio parou.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Progresso {
    pub titulo: String,
    pub tipo: TipoTitulo,
    pub ano: String,
    pub capa: Option<String>,
    pub episodio: Option<(u16, u16)>,
    pub versao: String,
    pub segundos: u32,
    pub duracao: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dados {
    pub listas: Vec<Lista>,
    pub favoritos: Vec<Favorito>,
    pub continuar: Vec<Progresso>,
    pub ultimo_canal: Option<String>,
    pub volume: u8,
    /// A saída de som; nada é a padrão do Windows. É deste computador e não vai para a cópia em arquivo.
    pub saida: Option<Saida>,
    /// Altura máxima do vídeo quando o canal oferece várias qualidades.
    pub altura_maxima: u32,
    /// O limite de 1080p que vinha de fábrica já deu lugar à maior qualidade.
    #[serde(default)]
    pub altura_revista: bool,
    pub mostrar_adulto: bool,
    pub vistos: Vec<Visto>,
    pub legenda: Legenda,
    /// Chave do TMDB do próprio usuário, para as sinopses. Não vai para a cópia em arquivo.
    pub chave_tmdb: String,
    /// Consulta o GitHub ao abrir e uma vez por dia.
    pub procurar_versao: bool,
    /// O canal visto antes do último, para alternar entre os dois.
    pub canal_anterior: Option<String>,
    /// Minutos do canal ao vivo guardados em disco; 0 desliga.
    pub rever_canal: u16,
    pub pular_aberturas: bool,
    /// Programas e jogos com aviso ou gravação marcada.
    pub marcados: Vec<Marcado>,
    /// Séries do guia gravadas sozinhas.
    pub seguidas: Vec<Seguida>,
    /// Aberturas marcadas pelo usuário.
    pub aberturas: Vec<Abertura>,
    pub ao_fechar: AoFechar,
    /// Já explicou que continua perto do relógio.
    pub avisou_relogio: bool,
    /// Do título ou canal, a fonte que tocou bem por último. São só resumos dos nomes e endereços.
    pub fontes_boas: Vec<(u64, u64)>,
}

/// Programa marcado no guia ou jogo marcado em Eventos.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marcado {
    pub canal: String,
    pub nome: String,
    /// Em segundos desde 1970.
    pub inicio: i64,
    pub fim: i64,
    /// Grava em vez de só avisar.
    pub gravar: bool,
    /// Marcado sozinho por uma série seguida: por onde o episódio é reconhecido.
    #[serde(default)]
    pub serie: Vec<u64>,
}

/// Série do guia com todos os episódios gravados.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seguida {
    pub canal: String,
    pub nome: String,
    /// Os episódios já gravados ou dispensados.
    pub feitos: Vec<u64>,
}

/// Abertura marcada em um episódio, em segundos. Vale para os outros da temporada.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Abertura {
    pub serie: String,
    pub temporada: u16,
    pub episodio: u16,
    pub inicio: f64,
    pub fim: f64,
    /// As bases da internet tinham outra: nos vizinhos, esta também vale mais.
    pub corrige: bool,
}

/// O que o botão de fechar da janela faz.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AoFechar {
    /// Continua perto do relógio.
    #[default]
    Ficar,
    /// Só continua com algo marcado ou gravando.
    SeMarcado,
    Sair,
}

impl Seguida {
    fn eh(&self, canal: &str, nome: &str) -> bool {
        self.canal == canal && normalizar(&self.nome) == normalizar(nome)
    }
}

/// Número que resume um texto, para lembrar dele sem guardá-lo.
pub fn resumo(t: &str) -> u64 {
    let mut h = DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

impl Default for Dados {
    fn default() -> Self {
        Self {
            listas: Vec::new(),
            favoritos: Vec::new(),
            continuar: Vec::new(),
            ultimo_canal: None,
            volume: 100,
            saida: None,
            altura_maxima: MAIOR_ALTURA,
            altura_revista: true,
            mostrar_adulto: false,
            vistos: Vec::new(),
            legenda: Legenda::default(),
            chave_tmdb: String::new(),
            procurar_versao: true,
            canal_anterior: None,
            rever_canal: 30,
            pular_aberturas: false,
            marcados: Vec::new(),
            seguidas: Vec::new(),
            aberturas: Vec::new(),
            ao_fechar: AoFechar::default(),
            avisou_relogio: false,
            fontes_boas: Vec::new(),
        }
    }
}

/// Sem limite: a maior qualidade que houver.
pub const MAIOR_ALTURA: u32 = 4320;
const MAXIMO_CONTINUAR: usize = 40;
const MAXIMO_FONTES: usize = 500;
/// Episódios lembrados de cada série seguida.
const MAXIMO_FEITOS: usize = 1000;
/// Menos que isto foi só uma espiada, em segundos.
const MINIMO_CONTINUAR: u32 = 10;

impl Dados {
    pub fn abrir() -> Self {
        Self::abrir_de(&pasta().join("dados.bin"))
    }

    fn abrir_de(caminho: &Path) -> Self {
        let de = |c: &Path| serde_json::from_slice::<Self>(&ler(c)?).ok();
        let dados = de(caminho).or_else(|| {
            // Um arquivo que não abre fica guardado: o próximo salvamento apagaria tudo.
            if caminho.exists() {
                _ = fs::rename(caminho, caminho.with_extension("ilegivel"));
            }
            de(&caminho.with_extension("anterior"))
        });
        dados.unwrap_or_default().revisar()
    }

    fn revisar(mut self) -> Self {
        if !self.altura_revista {
            self.altura_revista = true;
            if self.altura_maxima == 1080 {
                self.altura_maxima = MAIOR_ALTURA;
            }
        }
        self
    }

    pub fn salvar(&self) -> io::Result<()> {
        self.salvar_em(&pasta().join("dados.bin"))
    }

    /// A versão de antes fica ao lado, para o caso de esta não abrir.
    fn salvar_em(&self, caminho: &Path) -> io::Result<()> {
        let novo = provisorio(caminho, &serde_json::to_vec(self)?, true)?;
        if caminho.exists() {
            fs::rename(caminho, caminho.with_extension("anterior"))?;
        }
        fs::rename(novo, caminho)
    }

    pub fn eh_favorito(&self, grupo: Grupo, nome: &str) -> bool {
        self.favoritos.iter().any(|f| f.nome == nome && f.grupo.mesmo(grupo))
    }

    pub fn alternar_favorito(&mut self, f: Favorito) {
        let antes = self.favoritos.len();
        self.favoritos.retain(|x| x.nome != f.nome || !x.grupo.mesmo(f.grupo));
        if self.favoritos.len() == antes {
            self.favoritos.push(f);
        }
    }

    /// Guarda o ponto; perto do fim, conta como visto. Um filme visto sai de "Continuar assistindo".
    pub fn marcar_progresso(&mut self, p: Progresso) {
        self.esquecer(p.tipo, &p.titulo);
        let acabou = p.duracao > 0 && u64::from(p.segundos) * 100 >= u64::from(p.duracao) * 95;
        if acabou {
            self.marcar_visto(p.tipo, &p.titulo, p.episodio, true);
        }
        if p.segundos >= MINIMO_CONTINUAR && !(acabou && p.tipo == TipoTitulo::Filme) {
            self.continuar.insert(0, p);
            self.continuar.truncate(MAXIMO_CONTINUAR);
        }
    }

    pub fn esquecer(&mut self, tipo: TipoTitulo, titulo: &str) {
        self.continuar
            .retain(|p| p.titulo != titulo || p.tipo.eh_serie() != tipo.eh_serie());
    }

    pub fn progresso(&self, tipo: TipoTitulo, titulo: &str) -> Option<&Progresso> {
        self.continuar
            .iter()
            .find(|p| p.titulo == titulo && p.tipo.eh_serie() == tipo.eh_serie())
    }

    pub fn eh_visto(&self, tipo: TipoTitulo, titulo: &str, episodio: Option<(u16, u16)>) -> bool {
        self.vistos
            .iter()
            .any(|v| v.titulo == titulo && v.serie == tipo.eh_serie() && v.episodio == episodio)
    }

    pub fn marcar_visto(&mut self, tipo: TipoTitulo, titulo: &str, episodio: Option<(u16, u16)>, sim: bool) {
        let v = Visto {
            serie: tipo.eh_serie(),
            titulo: titulo.into(),
            episodio,
        };
        self.vistos.retain(|x| *x != v);
        if sim {
            self.vistos.push(v);
        }
    }

    /// Anota o canal visto agora; o de antes fica à mão para voltar.
    pub fn marcar_canal(&mut self, nome: &str) {
        if self.ultimo_canal.as_deref() != Some(nome) {
            self.canal_anterior = self.ultimo_canal.replace(nome.into());
        }
    }

    /// Marca um programa; com aviso e gravação no mesmo horário, fica o último pedido.
    pub fn marcar(&mut self, m: Marcado) {
        self.desmarcar(&m.canal, m.inicio);
        self.marcados.push(m);
        self.marcados.sort_by_key(|m| m.inicio);
    }

    /// Um episódio de série desmarcado não volta com o próximo guia.
    pub fn desmarcar(&mut self, canal: &str, inicio: i64) {
        if let Some(m) = self.marcado(canal, inicio).cloned() {
            self.anotar_episodio(canal, &m.nome, &m.serie);
        }
        self.marcados.retain(|m| m.canal != canal || m.inicio != inicio);
    }

    pub fn marcado(&self, canal: &str, inicio: i64) -> Option<&Marcado> {
        self.marcados.iter().find(|m| m.canal == canal && m.inicio == inicio)
    }

    pub fn segue(&self, canal: &str, nome: &str) -> bool {
        self.seguidas.iter().any(|s| s.eh(canal, nome))
    }

    pub fn seguir(&mut self, canal: &str, nome: &str, sim: bool) {
        self.seguidas.retain(|s| !s.eh(canal, nome));
        if sim {
            self.seguidas.push(Seguida {
                canal: canal.into(),
                nome: nome.into(),
                feitos: Vec::new(),
            });
        } else {
            let n = normalizar(nome);
            self.marcados
                .retain(|m| m.serie.is_empty() || m.canal != canal || normalizar(&m.nome) != n);
        }
    }

    /// O episódio foi gravado ou dispensado.
    pub fn anotar_episodio(&mut self, canal: &str, nome: &str, chaves: &[u64]) {
        if let Some(s) = self.seguidas.iter_mut().find(|s| s.eh(canal, nome)) {
            for c in chaves {
                if !s.feitos.contains(c) {
                    s.feitos.push(*c);
                }
            }
            let sobra = s.feitos.len().saturating_sub(MAXIMO_FEITOS);
            s.feitos.drain(..sobra);
        }
    }

    /// A abertura marcada neste episódio ou, sem ela, no mais próximo da temporada.
    pub fn abertura(&self, serie: &str, (temporada, episodio): (u16, u16)) -> Option<&Abertura> {
        self.aberturas
            .iter()
            .filter(|a| a.serie == serie && a.temporada == temporada)
            .min_by_key(|a| a.episodio.abs_diff(episodio))
    }

    pub fn marcar_abertura(&mut self, a: Abertura) {
        self.apagar_abertura(&a.serie, (a.temporada, a.episodio));
        self.aberturas.push(a);
    }

    pub fn apagar_abertura(&mut self, serie: &str, (temporada, episodio): (u16, u16)) {
        self.aberturas
            .retain(|a| a.serie != serie || a.temporada != temporada || a.episodio != episodio);
    }

    /// A fonte que funcionou da última vez, se ainda está entre estas.
    pub fn fonte_boa(&self, quem: &str, fontes: &[Fonte]) -> Option<usize> {
        let quem = resumo(quem);
        let boa = self.fontes_boas.iter().find(|f| f.0 == quem)?.1;
        fontes.iter().position(|f| resumo(&f.url) == boa)
    }

    /// `true` quando mudou alguma coisa.
    pub fn guardar_fonte(&mut self, quem: &str, url: &str) -> bool {
        let nova = (resumo(quem), resumo(url));
        if self.fontes_boas.contains(&nova) {
            return false;
        }
        self.fontes_boas.retain(|f| f.0 != nova.0);
        self.fontes_boas.insert(0, nova);
        self.fontes_boas.truncate(MAXIMO_FONTES);
        true
    }

    /// Um título guardado com o nome de uma das versões passa para o nome da lista.
    pub fn renomear(&mut self, serie: bool, de: &str, para: &str) {
        for f in &mut self.favoritos {
            if f.nome == de && matches!(f.grupo, Grupo::Titulo(t) if t.eh_serie() == serie) {
                f.nome = para.into();
            }
        }
        let mut vistos = HashSet::new();
        self.favoritos
            .retain(|f| !matches!(f.grupo, Grupo::Titulo(t) if !vistos.insert((t.eh_serie(), f.nome.clone()))));
        for p in &mut self.continuar {
            if p.titulo == de && p.tipo.eh_serie() == serie {
                p.titulo = para.into();
            }
        }
        // Se as duas versões foram começadas, vale a mais recente.
        let mut vistos = HashSet::new();
        self.continuar
            .retain(|p| vistos.insert((p.tipo.eh_serie(), p.titulo.clone())));
        for v in &mut self.vistos {
            if v.titulo == de && v.serie == serie {
                v.titulo = para.into();
            }
        }
        for a in &mut self.aberturas {
            if serie && a.serie == de {
                a.serie = para.into();
            }
        }
    }

    /// Texto para levar a outro computador. Sai sem cifra, porque a do Windows só abre neste.
    pub fn exportar(&self) -> io::Result<String> {
        let dados = Self {
            chave_tmdb: String::new(),
            fontes_boas: Vec::new(),
            saida: None,
            ..self.clone()
        };
        Ok(serde_json::to_string_pretty(&Copia { sharktv: 1, dados })?)
    }

    /// Junta uma cópia ao que já existe, sem apagar nada. Devolve se chegou alguma lista nova.
    pub fn importar(&mut self, texto: &str) -> io::Result<bool> {
        let c: Copia = serde_json::from_str(texto.trim_start_matches('\u{feff}'))
            .map_err(|_| io::Error::other("o arquivo não é uma cópia do SharkTV"))?;
        if c.sharktv != 1 {
            return Err(io::Error::other("a cópia é de uma versão mais nova do SharkTV"));
        }
        let antes = self.listas.len();
        for l in c.dados.listas {
            if !self.listas.contains(&l) {
                self.listas.push(l);
            }
        }
        for f in c.dados.favoritos {
            if !self.eh_favorito(f.grupo, &f.nome) {
                self.favoritos.push(f);
            }
        }
        for p in c.dados.continuar {
            if self.progresso(p.tipo, &p.titulo).is_none() {
                self.continuar.push(p);
            }
        }
        self.continuar.truncate(MAXIMO_CONTINUAR);
        for v in c.dados.vistos {
            if !self.vistos.contains(&v) {
                self.vistos.push(v);
            }
        }
        for m in c.dados.marcados {
            if self.marcado(&m.canal, m.inicio).is_none() {
                self.marcar(m);
            }
        }
        for s in c.dados.seguidas {
            if !self.segue(&s.canal, &s.nome) {
                self.seguidas.push(s);
            }
        }
        for a in c.dados.aberturas {
            let onde = (a.temporada, a.episodio);
            if self.abertura(&a.serie, onde).is_none_or(|x| x.episodio != a.episodio) {
                self.aberturas.push(a);
            }
        }
        self.ultimo_canal = self.ultimo_canal.take().or(c.dados.ultimo_canal);
        Ok(self.listas.len() > antes)
    }
}

#[derive(Serialize, Deserialize)]
struct Copia {
    /// Versão do formato.
    sharktv: u32,
    dados: Dados,
}

/// `SHARKTV_DADOS` troca a pasta, para testar sem tocar nos dados reais.
pub fn pasta() -> PathBuf {
    env::var_os("SHARKTV_DADOS").map_or_else(
        || PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join("SharkTV"),
        PathBuf::from,
    )
}

fn copia(url: &str) -> PathBuf {
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    pasta().join("copias").join(format!("{:016x}.bin", h.finish()))
}

pub fn guardar_copia(url: &str, texto: &str) {
    // Sem a cópia o app só perde o uso sem rede.
    let caminho = copia(url);
    if let Ok(novo) = provisorio(&caminho, texto.as_bytes(), false) {
        _ = fs::rename(novo, caminho);
    }
}

pub fn ler_copia(url: &str) -> Option<String> {
    String::from_utf8(ler(&copia(url))?).ok()
}

/// A cópia, se foi guardada há menos de `validade`.
pub fn ler_copia_nova(url: &str, validade: Duration) -> Option<String> {
    let quando = fs::metadata(copia(url)).ok()?.modified().ok()?;
    ler_copia(url).filter(|_| quando.elapsed().is_ok_and(|e| e < validade))
}

/// A cópia continua em uso, mesmo sem ter mudado: `limpar_copias` a poupa.
pub fn usar_copia(url: &str) {
    if let Ok(f) = fs::File::options().write(true).open(copia(url)) {
        _ = f.set_modified(SystemTime::now());
    }
}

/// Apaga as cópias que ninguém usa há mais de `idade`.
pub fn limpar_copias(idade: Duration) {
    limpar_pasta(&pasta().join("copias"), idade);
}

fn limpar_pasta(pasta: &Path, idade: Duration) {
    for e in fs::read_dir(pasta).into_iter().flatten().flatten() {
        // O provisório que sobrou de um travamento não serve para nada.
        let idade = if e.path().extension().is_some_and(|x| x == "novo") {
            idade.min(Duration::from_secs(24 * 3600))
        } else {
            idade
        };
        let velha = |m: fs::Metadata| m.modified().is_ok_and(|t| t.elapsed().is_ok_and(|p| p >= idade));
        if e.metadata().is_ok_and(velha) {
            _ = fs::remove_file(e.path());
        }
    }
}

/// Grava ao lado do destino, com nome próprio: duas threads podem guardar a mesma cópia.
/// Com `firme`, só volta quando os dados estão mesmo no disco.
fn provisorio(destino: &Path, dados: &[u8], firme: bool) -> io::Result<PathBuf> {
    static NUMERO: AtomicU64 = AtomicU64::new(0);
    if let Some(p) = destino.parent() {
        fs::create_dir_all(p)?;
    }
    let n = NUMERO.fetch_add(1, Relaxed);
    let novo = destino.with_extension(format!("{}-{n}.novo", std::process::id()));
    let mut f = fs::File::create(&novo)?;
    f.write_all(&cifrar(dados, true)?)?;
    if firme {
        f.sync_all()?;
    }
    Ok(novo)
}

fn ler(caminho: &Path) -> Option<Vec<u8>> {
    cifrar(&fs::read(caminho).ok()?, false).ok()
}

fn cifrar(dados: &[u8], fechar: bool) -> io::Result<Vec<u8>> {
    let entrada = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(dados.len()).map_err(io::Error::other)?,
        pbData: dados.as_ptr().cast_mut(),
    };
    let mut saida = CRYPT_INTEGER_BLOB::default();
    // SAFETY: a entrada vive até o fim da chamada, que só a lê; a saída é alocada pelo
    // Windows e liberada aqui depois de copiada.
    unsafe {
        if fechar {
            CryptProtectData(
                &entrada,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut saida,
            )
        } else {
            CryptUnprotectData(&entrada, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut saida)
        }
        .map_err(io::Error::other)?;
        let v = std::slice::from_raw_parts(saida.pbData, saida.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(saida.pbData.cast())));
        Ok(v)
    }
}

/// As fontes que o player sabe abrir; DASH protegido ainda não é aceito.
pub fn tocaveis(fontes: &[Fonte]) -> Vec<Fonte> {
    fontes
        .iter()
        .filter(|f| f.chave.is_none() && !f.url.split('?').next().unwrap_or("").ends_with(".mpd"))
        .cloned()
        .collect()
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn limite_de_fabrica_vira_a_maior_qualidade() {
        let ler = |t: &str| serde_json::from_str::<Dados>(t).unwrap().revisar().altura_maxima;
        assert_eq!(ler(r#"{"altura_maxima": 1080}"#), MAIOR_ALTURA);
        assert_eq!(ler(r#"{"altura_maxima": 720}"#), 720);
        // Escolhido depois da mudança: fica.
        assert_eq!(ler(r#"{"altura_maxima": 1080, "altura_revista": true}"#), 1080);
    }

    #[test]
    fn cifra_ida_e_volta() {
        let c = cifrar(b"senha", true).unwrap();
        assert!(!c.windows(5).any(|j| j == b"senha"));
        assert_eq!(cifrar(&c, false).unwrap(), b"senha");
    }

    #[test]
    fn dados_sobrevivem_a_um_arquivo_estragado() {
        let pasta = env::temp_dir().join(format!("sharktv-teste-{}", std::process::id()));
        let caminho = pasta.join("dados.bin");
        let com = |volume| Dados {
            volume,
            ..Dados::default()
        };
        com(10).salvar_em(&caminho).unwrap();
        com(20).salvar_em(&caminho).unwrap();
        assert_eq!(Dados::abrir_de(&caminho).volume, 20);
        fs::write(&caminho, b"estragado").unwrap();
        assert_eq!(Dados::abrir_de(&caminho).volume, 10);
        // O estragado foi guardado, e a cópia boa não se perde no próximo salvamento.
        assert_eq!(fs::read(pasta.join("dados.ilegivel")).unwrap(), b"estragado");
        com(30).salvar_em(&caminho).unwrap();
        assert_eq!(Dados::abrir_de(&caminho).volume, 30);

        fs::write(pasta.join("dados.1-1.novo"), b"").unwrap();
        limpar_pasta(&pasta, Duration::from_secs(60));
        assert!(caminho.exists() && pasta.join("dados.1-1.novo").exists());
        limpar_pasta(&pasta, Duration::ZERO);
        assert_eq!(fs::read_dir(&pasta).unwrap().count(), 0);
        fs::remove_dir(pasta).unwrap();
    }

    #[test]
    fn progresso_some_no_fim_do_filme() {
        let mut d = Dados::default();
        let p = |s| Progresso {
            titulo: "F".into(),
            tipo: TipoTitulo::Filme,
            ano: String::new(),
            capa: None,
            episodio: None,
            versao: String::new(),
            segundos: s,
            duracao: 100,
        };
        d.marcar_progresso(p(40));
        assert_eq!(d.progresso(TipoTitulo::Filme, "F").unwrap().segundos, 40);
        d.marcar_progresso(p(97));
        assert!(d.continuar.is_empty());
        assert!(d.eh_visto(TipoTitulo::Filme, "F", None));
        assert!(!d.eh_visto(TipoTitulo::Serie, "F", None));
    }

    #[test]
    fn nomes_canais_e_fontes() {
        let mut d = Dados::default();
        for c in ["A", "A", "B", "A"] {
            d.marcar_canal(c);
        }
        assert_eq!(
            (d.ultimo_canal.as_deref(), d.canal_anterior.as_deref()),
            (Some("A"), Some("B"))
        );

        let filme = |nome: &str| Favorito {
            grupo: Grupo::Titulo(TipoTitulo::Filme),
            nome: nome.into(),
            ano: String::new(),
            capa: None,
        };
        d.favoritos = vec![filme("X IV"), filme("X 4"), filme("Y")];
        d.marcar_visto(TipoTitulo::Filme, "X IV", None, true);
        d.renomear(false, "X IV", "X 4");
        assert_eq!(d.favoritos.len(), 2);
        assert!(d.eh_visto(TipoTitulo::Filme, "X 4", None));

        let fontes = ["http://a", "http://b"].map(Fonte::nova);
        assert_eq!(d.fonte_boa("t", &fontes), None);
        assert!(d.guardar_fonte("t", "http://b") && !d.guardar_fonte("t", "http://b"));
        assert_eq!(d.fonte_boa("t", &fontes), Some(1));
        assert_eq!(d.fonte_boa("t", &fontes[..1]), None);

        let m = |gravar| Marcado {
            canal: "A".into(),
            nome: "Jogo".into(),
            inicio: 100,
            fim: 200,
            gravar,
            serie: Vec::new(),
        };
        d.marcar(m(false));
        d.marcar(m(true));
        assert!(d.marcados.len() == 1 && d.marcado("A", 100).is_some_and(|m| m.gravar));
    }

    #[test]
    fn copia_junta_sem_apagar() {
        let favorito = |nome: &str, tipo| Favorito {
            grupo: Grupo::Titulo(tipo),
            nome: nome.into(),
            ano: String::new(),
            capa: None,
        };
        let mut a = Dados {
            chave_tmdb: "segredo".into(),
            saida: Some(Saida {
                id: "{a}".into(),
                nome: "Fone".into(),
            }),
            listas: vec![Lista::Link {
                nome: "x".into(),
                url: "http://x/a.m3u".into(),
            }],
            favoritos: vec![favorito("A", TipoTitulo::Anime), favorito("B", TipoTitulo::Filme)],
            ..Dados::default()
        };
        a.marcar_visto(TipoTitulo::Serie, "A", Some((1, 2)), true);
        let t = a.exportar().unwrap();
        assert!(!t.contains("segredo") && !t.contains("Fone"));
        let mut b = Dados {
            favoritos: vec![favorito("A", TipoTitulo::Serie), favorito("C", TipoTitulo::Filme)],
            volume: 30,
            ..Dados::default()
        };
        assert!(b.importar(&t).unwrap());
        assert_eq!(
            b.favoritos.iter().map(|f| f.nome.as_str()).collect::<Vec<_>>(),
            ["A", "C", "B"]
        );
        assert!(b.eh_visto(TipoTitulo::Anime, "A", Some((1, 2))));
        assert_eq!(b.volume, 30);
        assert!(!b.importar(&t).unwrap());
        assert_eq!((b.favoritos.len(), b.vistos.len(), b.listas.len()), (3, 1, 1));
        assert!(b.importar("{}").is_err());
        assert!(b.importar("#EXTM3U").is_err());
    }

    #[test]
    fn abertura_vale_para_a_temporada() {
        let a = |episodio, inicio| Abertura {
            serie: "S".into(),
            temporada: 1,
            episodio,
            inicio,
            fim: inicio + 40.0,
            corrige: false,
        };
        let mut d = Dados::default();
        d.marcar_abertura(a(2, 60.0));
        d.marcar_abertura(a(8, 90.0));
        let inicio = |d: &Dados, onde| d.abertura("S", onde).map(|a| a.inicio);
        assert_eq!((inicio(&d, (1, 1)), inicio(&d, (1, 7))), (Some(60.0), Some(90.0)));
        assert_eq!((inicio(&d, (2, 1)), d.abertura("X", (1, 1))), (None, None));
        d.marcar_abertura(a(2, 70.0));
        assert_eq!((d.aberturas.len(), inicio(&d, (1, 2))), (2, Some(70.0)));
        d.apagar_abertura("S", (1, 2));
        assert_eq!(inicio(&d, (1, 2)), Some(90.0));
    }
}
