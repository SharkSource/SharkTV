//! Arquivos do app em `%APPDATA%\SharkTV`, cifrados para o usuário do Windows (DPAPI).

use crate::formato::Fonte;
use crate::formato::acervo::TipoTitulo;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::time::Duration;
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
    /// Altura máxima do vídeo quando o canal oferece várias qualidades.
    pub altura_maxima: u32,
    pub mostrar_adulto: bool,
    pub vistos: Vec<Visto>,
    pub legenda: Legenda,
    /// Chave do TMDB do próprio usuário, para as sinopses. Não vai para a cópia em arquivo.
    pub chave_tmdb: String,
    /// Consulta o GitHub ao abrir e uma vez por dia.
    pub procurar_versao: bool,
}

impl Default for Dados {
    fn default() -> Self {
        Self {
            listas: Vec::new(),
            favoritos: Vec::new(),
            continuar: Vec::new(),
            ultimo_canal: None,
            volume: 100,
            altura_maxima: 1080,
            mostrar_adulto: false,
            vistos: Vec::new(),
            legenda: Legenda::default(),
            chave_tmdb: String::new(),
            procurar_versao: true,
        }
    }
}

const MAXIMO_CONTINUAR: usize = 40;
/// Menos que isto foi só uma espiada, em segundos.
const MINIMO_CONTINUAR: u32 = 10;

impl Dados {
    pub fn abrir() -> Self {
        ler(&pasta().join("dados.bin"))
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn salvar(&self) -> io::Result<()> {
        gravar(&pasta().join("dados.bin"), &serde_json::to_vec(self)?)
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

    /// Texto para levar a outro computador. Sai sem cifra, porque a do Windows só abre neste.
    pub fn exportar(&self) -> io::Result<String> {
        let dados = Self {
            chave_tmdb: String::new(),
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
    _ = gravar(&copia(url), texto.as_bytes());
}

pub fn ler_copia(url: &str) -> Option<String> {
    String::from_utf8(ler(&copia(url))?).ok()
}

/// A cópia, se foi guardada há menos de `validade`.
pub fn ler_copia_nova(url: &str, validade: Duration) -> Option<String> {
    let quando = fs::metadata(copia(url)).ok()?.modified().ok()?;
    ler_copia(url).filter(|_| quando.elapsed().is_ok_and(|e| e < validade))
}

/// Apaga cópias de listas que não são mais usadas.
pub fn limpar_copias(em_uso: &HashSet<String>) {
    let usadas: HashSet<PathBuf> = em_uso.iter().map(|u| copia(u)).collect();
    for e in fs::read_dir(pasta().join("copias")).into_iter().flatten().flatten() {
        if !usadas.contains(&e.path()) {
            _ = fs::remove_file(e.path());
        }
    }
}

fn gravar(caminho: &PathBuf, dados: &[u8]) -> io::Result<()> {
    if let Some(p) = caminho.parent() {
        fs::create_dir_all(p)?;
    }
    let provisorio = caminho.with_extension("novo");
    fs::write(&provisorio, cifrar(dados, true)?)?;
    fs::rename(provisorio, caminho)
}

fn ler(caminho: &PathBuf) -> Option<Vec<u8>> {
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

/// Primeira fonte que o player sabe abrir; DASH protegido ainda não é aceito.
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
    fn cifra_ida_e_volta() {
        let c = cifrar(b"senha", true).unwrap();
        assert!(!c.windows(5).any(|j| j == b"senha"));
        assert_eq!(cifrar(&c, false).unwrap(), b"senha");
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
    fn copia_junta_sem_apagar() {
        let favorito = |nome: &str, tipo| Favorito {
            grupo: Grupo::Titulo(tipo),
            nome: nome.into(),
            ano: String::new(),
            capa: None,
        };
        let mut a = Dados {
            chave_tmdb: "segredo".into(),
            listas: vec![Lista::Link {
                nome: "x".into(),
                url: "http://x/a.m3u".into(),
            }],
            favoritos: vec![favorito("A", TipoTitulo::Anime), favorito("B", TipoTitulo::Filme)],
            ..Dados::default()
        };
        a.marcar_visto(TipoTitulo::Serie, "A", Some((1, 2)), true);
        let t = a.exportar().unwrap();
        assert!(!t.contains("segredo"));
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
}
