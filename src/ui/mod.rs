//! A janela: guarda o estado, recebe as ações e escolhe o que mostrar.

mod ajustes;
mod apoio;
mod cartoes;
mod eventos;
mod grade;
mod gravacoes;
mod paginas;
mod sugestoes;
mod tema;
mod tocador;

use crate::aviso;
use crate::bandeja::{self, Pedido};
use crate::midia::{Botao, Midia};
use crate::sistema::{self, Arquivo};
use ajustes::Formulario;
use apoio::Dormir;
use cartoes::Capa;
use gravacoes::Gravado;
use nucleo::atualizacao::{self, Nova};
use nucleo::biblioteca::{self, Conteudo, Parte, Titulo};
use nucleo::dados::{AoFechar, Dados, Favorito, Legenda, Lista, Marcado};
use nucleo::filtros::{self, Visto};
use nucleo::formato::acervo::{Destaque, Detalhes, Episodio, Fichas, TipoTitulo, Versao, marca};
use nucleo::formato::catalogo::{CATEGORIAS, Radio};
use nucleo::formato::guia::Guia;
use nucleo::formato::{Canal, normalizar};
use nucleo::jogos::{self, Jogo};
use nucleo::notas::{self, Info, Obra, Pessoa, Procurado, Sobre};
use nucleo::player::{Fala, Gravacao, Saida, saidas};
use nucleo::relacionados::{self, Alvo};
use nucleo::trechos::Trecho;
use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tema::*;
use tocador::{Controle, Item, Tocador};
use windows_reactor::*;

const TAMANHO: (f64, f64) = (1280.0, 860.0);
const MINIMO: (f64, f64) = (880.0, 600.0);
/// Espera a digitação parar antes de procurar.
const DIGITACAO: Duration = Duration::from_millis(150);
const MINUTO: Duration = Duration::from_secs(60);
/// Em Ajustes, de quanto em quanto tempo se procuram fones e caixas ligados ou desligados.
const RITMO_DAS_SAIDAS: Duration = Duration::from_secs(2);
/// O guia e as listas mudam ao longo do dia.
const VALIDADE: Duration = Duration::from_secs(6 * 3600);
/// Entre uma consulta de versão nova e outra; sem rede, tenta antes.
const CONSULTA: Duration = Duration::from_secs(24 * 3600);
const CONSULTA_FALHOU: Duration = Duration::from_secs(15 * 60);
/// Placares velhos demais para a página de Eventos.
const PLACAR: Duration = Duration::from_secs(100);
const MAXIMO_ACHADOS: usize = 60;
const MAXIMO_PARECIDOS: usize = 28;
/// Páginas de título e de pessoa que o botão de voltar refaz.
const MAXIMO_PASSOS: usize = 30;

pub fn abrir() -> windows_core::Result<()> {
    App::run_component::<Janela>(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pagina {
    Inicio,
    Vivo,
    Filmes,
    Series,
    Eventos,
    Radios,
    Favoritos,
    Ajustes,
    Busca,
    /// Fileiras do Início abertas por inteiro.
    Continuar,
    ParaVoce,
    Destaque(usize),
}

impl Pagina {
    fn volta_ao_inicio(self) -> bool {
        matches!(self, Self::Continuar | Self::ParaVoce | Self::Destaque(_))
    }
}

/// Parte do acervo mostrada em Filmes ou Séries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Secao {
    #[default]
    Todas,
    /// O que não é de nenhuma das outras.
    Comuns,
    Animes,
    Doramas,
    /// Novelas e novelinhas.
    Novelas,
    Infantil,
}

impl Secao {
    fn serve(self, marcas: u8) -> bool {
        match self {
            Self::Todas => true,
            Self::Comuns => marcas == 0,
            Self::Animes => marcas & marca::ANIME != 0,
            Self::Doramas => marcas & marca::DORAMA != 0,
            Self::Novelas => marcas & marca::NOVELA != 0,
            Self::Infantil => marcas & marca::INFANTIL != 0,
        }
    }
}

/// Ordem de Filmes e Séries.
pub const ORDENS: [&str; 4] = ["Mais populares", "Nome, de A a Z", "Mais novos", "Maior nota"];

/// Nota mínima de cada opção do filtro, vezes 10.
pub const NOTAS: [u8; 5] = [0, 50, 60, 70, 80];

/// Opções do filtro de ano: nome, primeiro e último ano.
pub fn periodos() -> Vec<(String, u16, u16)> {
    let atual = jogos::data(sistema::dia(sistema::agora())).0 as u16;
    let mut v = vec![("Qualquer ano".to_string(), 0, u16::MAX)];
    v.extend((atual.saturating_sub(5)..=atual).rev().map(|a| (a.to_string(), a, a)));
    let mut decada = (atual - 6) / 10 * 10;
    v.push((format!("{decada} a {}", atual - 6), decada, atual - 6));
    while decada > 1980 {
        decada -= 10;
        v.push((
            format!("Anos {}", if decada < 2000 { decada - 1900 } else { decada }),
            decada,
            decada + 9,
        ));
    }
    v.push(("Antes de 1980".into(), 1, 1979));
    v
}

/// O que o usuário pode pedir na tela.
#[derive(Clone)]
pub enum Acao {
    Ir(Pagina),
    Voltar,
    Abrir(TipoTitulo, String),
    /// Os títulos da lista com esta pessoa.
    Pessoa(Pessoa),
    /// Abre e já toca de onde parou.
    Continuar(TipoTitulo, String),
    Esquecer(TipoTitulo, String),
    Assistir(String),
    Ouvir(String),
    /// Episódio e se continua de onde parou.
    TocarTitulo(Option<(u16, u16)>, bool),
    Favoritar(Favorito),
    Virar(String, usize),
    Categoria(String),
    Genero(String),
    Secao(Secao),
    Periodo(usize),
    Nota(usize),
    Ordem(usize),
    AbrirFormulario(bool),
    /// Canais, guia ou gravações.
    AbaVivo(usize),
    Marcar(Marcado),
    /// Canal e começo do programa.
    Desmarcar(String, i64),
    FecharLembrete,
    /// Grava ou deixa de gravar todos os episódios: canal e nome no guia.
    Seguir(String, String, bool),
    AoFechar(AoFechar),
    PararGravacao(u32),
    AbrirGravado(PathBuf),
    PastaDeGravacoes,
    /// Minutos guardados do canal ao vivo.
    ReverCanal(u16),
    PularAberturas(bool),
    /// Começo da grade em segundos desde 1970; 0 segue o relógio.
    HoraDoGuia(i64),
    AbaEventos(usize),
    SoMeusCanais(bool),
    FiltroFavoritos(String),
    OrdemFavoritos(usize),
    Visto(TipoTitulo, String, Option<(u16, u16)>, bool),
    TemporadaVista(bool),
    Pagina(String),
    Aba(usize),
    Versao(String),
    Temporada(u16),
    Formulario(Formulario),
    EscolherArquivo,
    AdicionarLista,
    RemoverLista(usize),
    Atualizar,
    Altura(u32),
    Saida(Option<Saida>),
    Adulto(bool),
    LimparHistorico,
    Legenda(Legenda),
    ChaveTmdb(String),
    GuardarChave,
    Exportar,
    Importar,
    ProcurarVersao,
    /// Baixa e instala, ou abre a página quando não dá para instalar daqui.
    Instalar,
    AdiarVersao,
    AvisarVersao(bool),
    FecharAviso,
    Player(Controle),
}

pub enum Message {
    Acao(Acao),
    /// Parte de um carregamento; o número descarta os antigos.
    Parte(u32, Parte),
    Carregou(u32),
    Nada,
    Tamanho(f64, f64),
    Esquema(ColorScheme),
    Pronta(isize),
    Digitou(String),
    Procurar,
    FocarBusca,
    Minuto,
    Conteudo(u32, std::result::Result<Arc<Conteudo>, String>),
    Arquivo(Option<PathBuf>),
    Info(u32, Info),
    /// Obras da pessoa, ou nada quando o TMDB não respondeu.
    Obras(u32, Option<Vec<Obra>>),
    Placares(Vec<Jogo>),
    ProcurarSaidas,
    Saidas(Vec<Saida>),
    /// Cópia guardada em arquivo, ou o motivo de não ter sido.
    Exportou(std::result::Result<String, String>),
    Importou(std::result::Result<String, String>),
    /// Resposta da consulta e se foi o usuário que pediu.
    Versao(std::result::Result<Option<Nova>, String>, bool),
    Baixou(u8),
    Instalador(std::result::Result<PathBuf, String>),
    Midia(Botao),
    /// O player mudou de fase.
    Player,
    Medida((u32, u32), (f32, f32)),
    Mexeu,
    Esconder,
    Tique,
    Guardar,
    Pular,
    /// O volume parou de mudar.
    Volume,
    /// O número é o do vídeo que pediu; se ele já mudou, a resposta não serve.
    Trechos(u32, Vec<Trecho>),
    Fronteira,
    Contagem,
    Provada(u32),
    Dormir,
    /// A janela ou o ícone perto do relógio.
    Bandeja(Pedido),
    /// Some com o recado sobre o vídeo.
    Nota,
    Falas(u32, String, std::result::Result<Vec<Fala>, String>),
    /// Uma gravação terminou ou andou.
    Gravacoes,
    /// Hora de conferir os programas marcados.
    Marcados,
    /// Clique no aviso do Windows, com o canal.
    DoAviso(String),
    Sugestoes(u32, Vec<Vec<Obra>>),
    /// Título, temporada e os episódios dela.
    Sobre(u32, u16, Vec<Sobre>),
    /// Chegou mais do TMDB para os filtros.
    Filtros,
    /// O TMDB não aceitou a chave.
    ChaveRecusada,
}

pub type Enviar = LocalSender<Message>;

pub fn ao(e: &Enviar, a: Acao) -> Callback<()> {
    e.callback(move |()| Message::Acao(a.clone()))
}

/// `1:02:33` ou `4:05`.
pub fn duracao(s: i64) -> String {
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Em que pé está a versão nova.
#[derive(Clone, Default, PartialEq)]
enum Novidade {
    #[default]
    Nenhuma,
    Procurando,
    EmDia,
    Nova(Nova),
    Baixando(Nova, u8),
    /// Baixada enquanto um vídeo tocava: espera o usuário mandar instalar.
    Pronta(Nova, PathBuf),
    Instalando,
    Falhou(String),
}

/// Página aberta de um filme ou série.
pub struct Detalhe {
    id: u32,
    capa: Capa,
    conteudo: Option<std::result::Result<Arc<Conteudo>, String>>,
    versao: String,
    temporada: u16,
    /// Toca assim que os vídeos chegarem.
    retomar: bool,
    info: Info,
    /// O TMDB já respondeu, ou não há chave para perguntar.
    respondido: bool,
    /// Da lista do usuário.
    colecao: Vec<Capa>,
    parecidos: Vec<Capa>,
    /// Nomes e resumos por temporada; vazio enquanto não chegam.
    sobre: HashMap<u16, Vec<Sobre>>,
}

/// Página aberta de uma pessoa do elenco.
pub struct Artista {
    id: u32,
    pessoa: Pessoa,
    obras: Option<Option<Vec<Obra>>>,
    /// Os títulos dela que estão na lista.
    capas: Vec<Capa>,
}

/// Página deixada para trás, para o botão de voltar.
enum Passo {
    Titulo(Box<Detalhe>),
    Artista(Artista),
}

/// O título de número `id`, à vista ou deixado para trás.
fn achar_detalhe<'a>(atual: &'a mut Option<Detalhe>, passos: &'a mut [Passo], id: u32) -> Option<&'a mut Detalhe> {
    let antes = passos.iter_mut().filter_map(|p| match p {
        Passo::Titulo(d) => Some(&mut **d),
        Passo::Artista(_) => None,
    });
    atual.iter_mut().chain(antes).find(|d| d.id == id)
}

impl Detalhe {
    fn todos(&self) -> &[Episodio] {
        match &self.conteudo {
            Some(Ok(c)) => match &**c {
                Conteudo::Serie(e) => e,
                Conteudo::Filme(_) => &[],
            },
            _ => &[],
        }
    }

    fn temporadas(&self) -> Vec<u16> {
        let mut t: Vec<u16> = self.todos().iter().map(|e| e.temporada).collect();
        t.dedup();
        t
    }

    fn episodios(&self, temporada: u16) -> impl Iterator<Item = &Episodio> {
        self.todos().iter().filter(move |e| e.temporada == temporada)
    }

    fn episodio(&self, onde: (u16, u16)) -> Option<&Episodio> {
        self.todos().iter().find(|e| (e.temporada, e.numero) == onde)
    }

    /// Nome e resumo do TMDB, só se a temporada da lista tem a mesma numeração.
    fn sobre(&self, (temporada, numero): (u16, u16)) -> Option<&Sobre> {
        let v = self.sobre.get(&temporada)?;
        let ultimo = |n: Option<u16>| n.unwrap_or(0);
        let serve =
            ultimo(self.episodios(temporada).map(|e| e.numero).max()) <= ultimo(v.iter().map(|s| s.numero).max());
        v.iter().find(|s| serve && s.numero == numero)
    }

    /// O nome da lista ou, se ela só traz o número, o do TMDB.
    fn nome_do_episodio(&self, onde: (u16, u16)) -> Option<&str> {
        let da_lista = self.episodio(onde).map_or("", |e| e.nome.as_str());
        let generico = |n: &str| {
            let n = normalizar(n);
            let resto = n.trim_start_matches("episodio").trim_start_matches("ep").trim();
            resto.chars().all(|c| c.is_ascii_digit() || c == ' ')
        };
        if !generico(da_lista) {
            return Some(da_lista);
        }
        self.sobre(onde).map(|s| s.nome.as_str()).filter(|n| !generico(n))
    }

    fn versoes(&self) -> Vec<&'static str> {
        let nomes = |v: &[Versao]| v.iter().map(|v| v.nome).collect::<Vec<_>>();
        match &self.conteudo {
            Some(Ok(c)) => match &**c {
                Conteudo::Filme(v) => nomes(v),
                Conteudo::Serie(e) => {
                    let mut todas: Vec<&'static str> = Vec::new();
                    for n in e.iter().flat_map(|e| nomes(&e.versoes)) {
                        if !todas.contains(&n) {
                            todas.push(n);
                        }
                    }
                    todas
                }
            },
            _ => Vec::new(),
        }
    }
}

#[derive(Default)]
struct Achados {
    canais: Vec<u32>,
    titulos: Vec<u32>,
    radios: Vec<u32>,
}

#[derive(Default)]
struct Eventos {
    /// Só os placares, como vieram.
    placares: Vec<Jogo>,
    /// Com os canais da lista.
    jogos: Rc<Vec<Jogo>>,
    quando: Option<Instant>,
    buscando: bool,
    aba: usize,
    todos: bool,
}

pub struct Janela {
    dados: Rc<Dados>,
    canais: Rc<Vec<Canal>>,
    radios: Rc<Vec<Radio>>,
    titulos: Rc<Vec<Titulo>>,
    guia: Rc<Guia>,
    fichas: Arc<Fichas>,
    detalhes: Rc<Detalhes>,
    /// Do TMDB; só vale com a chave guardada.
    tmdb: Arc<filtros::Estado>,
    destaques: Vec<(String, Vec<Destaque>)>,
    avisos: Vec<(InfoBarSeverity, String)>,
    carregando: bool,
    /// Número do carregamento atual.
    carga: u32,
    carregado: Instant,

    pagina: Pagina,
    /// Para onde a busca volta quando é apagada.
    antes: Pagina,
    detalhe: Option<Detalhe>,
    /// Só um dos dois fica aberto.
    artista: Option<Artista>,
    passos: Vec<Passo>,
    busca: String,
    achados: Achados,
    viradas: HashMap<String, usize>,
    categorias: Vec<String>,
    categoria: String,
    canais_vistos: Rc<Vec<u32>>,
    /// Com a quantidade de títulos.
    generos: Vec<(String, usize)>,
    /// Categorias que algum título da página tem.
    marcas: u8,
    /// Há ano e nota para filtrar.
    com_detalhes: bool,
    genero: String,
    secao: Secao,
    periodo: usize,
    nota: usize,
    ordem: usize,
    titulos_vistos: Rc<Vec<u32>>,
    aba: usize,
    filtro_favoritos: String,
    ordem_favoritos: usize,
    aba_vivo: usize,
    guia_inicio: i64,
    eventos: Eventos,
    formulario: Formulario,
    /// Formulário de lista à vista, mesmo com listas já cadastradas.
    adicionando: bool,
    chave: String,

    /// Recomendados, e de quais títulos e lista eles saíram.
    para_voce: Vec<Capa>,
    semeado: Option<(Vec<(TipoTitulo, String)>, usize)>,
    sugerindo: u32,

    /// Em andamento.
    gravacoes: Vec<(u32, Arc<Gravacao>)>,
    gravados: Vec<Gravado>,
    _gravacoes: Option<ComponentTimer>,
    _marcados: Option<ComponentTimer>,
    /// À vista, com o texto da hora e do canal.
    lembrete: Option<(Marcado, String)>,
    _lembrete: Option<ComponentTimer>,
    dormir: Option<Dormir>,
    _dormir: Option<ComponentTimer>,
    /// Fontes que falharam há pouco.
    falhas: HashMap<u64, Instant>,

    novidade: Novidade,
    /// "Agora não": some da frente, mas continua em Ajustes.
    adiada: bool,
    proxima_consulta: Instant,

    midia: Option<Midia>,
    player: Option<Tocador>,
    /// O volume mudou e ainda não foi guardado.
    volume_novo: Option<ComponentTimer>,
    pedidos: u32,
    /// As saídas de som conectadas; em dia só com os Ajustes abertos.
    saidas: Vec<Saida>,
    /// Ligado enquanto os Ajustes estão abertos, também durante a busca.
    busca_das_saidas: Option<ComponentTimer>,

    janela: isize,
    largura: f64,
    altura: f64,
    esquema: ColorScheme,
    /// Muda quando a página precisa ser refeita; as mensagens do player não mexem nela.
    versao: u64,
    pronta: RefCell<Option<(u64, View)>>,
    campo_busca: ElementRef<TextBox>,
    ponteiro: Rc<Cell<(Option<Instant>, f64, f64)>>,
    espera_busca: Option<ComponentTimer>,
    _minuto: Option<ComponentTimer>,
}

impl Component for Janela {
    type Input = ();
    type Message = Message;

    fn create(_: &(), context: &ComponentContext<Self>) -> Self {
        let mut j = Self {
            dados: Rc::new(Dados::abrir()),
            canais: Rc::default(),
            radios: Rc::default(),
            titulos: Rc::default(),
            guia: Rc::default(),
            fichas: Arc::default(),
            detalhes: Rc::default(),
            tmdb: Arc::default(),
            destaques: Vec::new(),
            avisos: Vec::new(),
            carregando: false,
            carga: 0,
            carregado: Instant::now(),
            pagina: Pagina::Inicio,
            antes: Pagina::Inicio,
            detalhe: None,
            artista: None,
            passos: Vec::new(),
            busca: String::new(),
            achados: Achados::default(),
            viradas: HashMap::new(),
            categorias: Vec::new(),
            categoria: String::new(),
            canais_vistos: Rc::default(),
            generos: Vec::new(),
            marcas: 0,
            com_detalhes: false,
            genero: String::new(),
            secao: Secao::Todas,
            periodo: 0,
            nota: 0,
            ordem: 0,
            titulos_vistos: Rc::default(),
            aba: 0,
            filtro_favoritos: String::new(),
            ordem_favoritos: 0,
            aba_vivo: 0,
            guia_inicio: 0,
            eventos: Eventos::default(),
            formulario: Formulario::default(),
            adicionando: false,
            chave: String::new(),
            para_voce: Vec::new(),
            semeado: None,
            sugerindo: 0,
            gravacoes: Vec::new(),
            gravados: Vec::new(),
            _gravacoes: None,
            _marcados: None,
            lembrete: None,
            _lembrete: None,
            dormir: None,
            _dormir: None,
            falhas: HashMap::new(),
            novidade: Novidade::default(),
            adiada: false,
            proxima_consulta: Instant::now(),
            midia: None,
            player: None,
            volume_novo: None,
            pedidos: 0,
            saidas: Vec::new(),
            busca_das_saidas: None,
            janela: 0,
            largura: TAMANHO.0,
            altura: TAMANHO.1,
            esquema: ColorScheme::Dark,
            versao: 0,
            pronta: RefCell::new(None),
            campo_busca: ElementRef::new(),
            ponteiro: Rc::new(Cell::new((None, 0.0, 0.0))),
            espera_busca: None,
            _minuto: Some(context.set_timeout(MINUTO, Message::Minuto)),
        };
        j.chave.clone_from(&j.dados.chave_tmdb);
        _ = context.run_window(|w| {
            sistema::por_icone(w.as_raw());
            Message::Pronta(w.as_raw() as isize)
        });
        j.carregar(context);
        context.spawn_background(|_| {
            // Depois da carga, que marca as cópias ainda em uso.
            std::thread::sleep(Duration::from_secs(120));
            biblioteca::arrumar();
            Message::Nada
        });
        j.procurar_versao(false, context);
        j
    }

    fn update(&mut self, m: Message, context: &ComponentContext<Self>) {
        let so_player = matches!(
            m,
            Message::Player
                | Message::Medida(..)
                | Message::Mexeu
                | Message::Esconder
                | Message::Tique
                | Message::Guardar
                | Message::Pular
                | Message::Volume
                | Message::Trechos(..)
                | Message::Fronteira
                | Message::Contagem
                | Message::Provada(_)
                | Message::Falas(..)
                | Message::Nota
                | Message::Midia(_)
                | Message::Acao(Acao::Player(_))
                | Message::Digitou(_)
                | Message::FocarBusca
                | Message::ProcurarSaidas
                | Message::Saidas(_)
        );
        if !so_player {
            self.versao += 1;
        }
        match m {
            Message::Acao(a) => self.agir(a, context),
            Message::Parte(n, p) if n == self.carga => self.receber(p, context),
            Message::Parte(..) => {}
            Message::Carregou(n) if n == self.carga => {
                self.carregando = false;
                self.acertar_series();
                self.conferir_marcados(context);
                self.buscar_filtros(context);
            }
            Message::Carregou(_) | Message::Nada => {}
            Message::Tamanho(l, a) => (self.largura, self.altura) = (l, a),
            Message::Esquema(e) => self.esquema = e,
            Message::Pronta(h) => {
                self.janela = h;
                let envio = context.completion();
                bandeja::ligar(h, move |p| _ = envio.clone().complete(Message::Bandeja(p)));
                self.conferir_marcados(context);
                // O instalador reabre assim quem estava escondido.
                if std::env::args_os().nth(1).is_some_and(|a| a == "--bandeja") {
                    _ = bandeja::esconder(self.janela, &self.situacao());
                }
            }
            Message::Digitou(t) => {
                // O campo também avisa quando o próprio app muda o texto.
                if t != self.busca {
                    self.busca = t;
                    self.espera_busca = Some(context.set_timeout(DIGITACAO, Message::Procurar));
                }
            }
            Message::Procurar => self.procurar(),
            Message::Volume => self.guardar_volume(),
            Message::FocarBusca => _ = self.campo_busca.request_focus(),
            Message::Minuto => {
                self._minuto = Some(context.set_timeout(MINUTO, Message::Minuto));
                if self.carregado.elapsed() > VALIDADE && !self.carregando {
                    self.carregar(context);
                }
                if self.pagina == Pagina::Eventos {
                    self.buscar_placares(context);
                }
                self.procurar_versao(false, context);
                self.trocar_escondido(context);
                // O computador pode ter dormido, e os outros timers, com ele.
                self.conferir_marcados(context);
            }
            Message::Conteudo(id, c) => {
                if let Some(d) = achar_detalhe(&mut self.detalhe, &mut self.passos, id) {
                    d.conteudo = Some(c);
                    let parou = self.dados.progresso(d.capa.tipo, &d.capa.nome);
                    let versoes = d.versoes();
                    d.versao = parou
                        .map(|p| p.versao.as_str())
                        .filter(|v| versoes.contains(v))
                        .or(versoes.first().copied())
                        .unwrap_or("")
                        .to_string();
                    d.temporada = parou
                        .and_then(|p| p.episodio)
                        .map(|e| e.0)
                        .or(d.temporadas().first().copied())
                        .unwrap_or(1);
                    if std::mem::take(&mut d.retomar) {
                        let (episodio, continuar) = self.proximo_episodio();
                        self.tocar_titulo(episodio, continuar, context);
                    }
                }
                self.buscar_episodios(id, context);
            }
            Message::Arquivo(c) => {
                if let Some(c) = c {
                    self.formulario.primeiro = c.to_string_lossy().into_owned();
                }
            }
            Message::Info(id, i) => {
                if let Some(d) = achar_detalhe(&mut self.detalhe, &mut self.passos, id) {
                    // A segunda resposta só acrescenta a nota do IMDb.
                    let muda = !d.respondido || d.info.recomendados != i.recomendados;
                    d.info = i;
                    d.respondido = true;
                    if muda {
                        self.relacionar(id);
                    }
                }
                self.buscar_episodios(id, context);
                self.buscar_trechos(context);
            }
            Message::Obras(id, o) => {
                let antes = self.passos.iter_mut().filter_map(|p| match p {
                    Passo::Artista(a) => Some(a),
                    Passo::Titulo(_) => None,
                });
                if let Some(a) = self.artista.iter_mut().chain(antes).find(|a| a.id == id) {
                    let achados = relacionados::casar(&self.titulos, &self.fichas, o.as_deref().unwrap_or(&[]));
                    a.capas = achados
                        .iter()
                        .map(|&i| paginas::capa_de(&self.titulos[i as usize]))
                        .collect();
                    a.obras = Some(o);
                }
            }
            Message::Placares(v) => {
                self.eventos.buscando = false;
                self.eventos.quando = Some(Instant::now());
                // Sem rede, ficam os últimos.
                if !v.is_empty() {
                    self.eventos.placares = v;
                }
                self.arrumar_jogos();
            }
            Message::ProcurarSaidas => _ = context.spawn_background(|_| Message::Saidas(saidas())),
            Message::Saidas(v) => {
                if v != self.saidas {
                    self.saidas = v;
                    self.versao += 1;
                }
                self.busca_das_saidas = Some(context.set_timeout(RITMO_DAS_SAIDAS, Message::ProcurarSaidas));
            }
            Message::Exportou(Ok(onde)) => self.recado(format!("Cópia guardada em {onde}.")),
            Message::Exportou(Err(e)) => self.avisar(format!("Não foi possível guardar a cópia: {e}.")),
            Message::Importou(r) => self.importar(r, context),
            Message::Versao(r, pedida) => self.versao_chegou(r, pedida),
            Message::Baixou(p) => {
                if let Novidade::Baixando(_, q) = &mut self.novidade {
                    *q = p;
                }
            }
            Message::Instalador(r) => self.baixou(r),
            Message::Midia(b) => self.controlar(tocador::do_botao(b), context),
            Message::Player => self.player_mudou(context),
            Message::Medida(p, e) => {
                if let Some(t) = &self.player {
                    t.player.redimensionar(p, e);
                }
            }
            Message::Mexeu => self.mostrar_controles(context),
            Message::Esconder => self.esconder_controles(),
            Message::Tique => self.tique(context),
            Message::Guardar => self.guardar_ponto(context),
            Message::Pular => self.pular(context),
            Message::Trechos(vez, v) => self.trechos_chegaram(vez, v, context),
            Message::Fronteira => self.acertar_trecho(context),
            Message::Contagem => self.contar(context),
            Message::Provada(vez) => self.fonte_provada(vez),
            Message::Dormir => self.hora_de_dormir(),
            Message::Falas(vez, nome, r) => self.falas_chegaram(vez, nome, r),
            Message::Bandeja(p) => self.da_bandeja(p),
            Message::Nota => {
                if let Some(t) = &mut self.player {
                    t.nota = None;
                }
            }
            Message::Gravacoes => self.gravacoes_mudaram(context),
            Message::Marcados => self.conferir_marcados(context),
            Message::DoAviso(canal) => {
                bandeja::mostrar(self.janela, true);
                self.agir(Acao::Assistir(canal), context);
            }
            Message::Sugestoes(n, v) if n == self.sugerindo => self.montar_sugestoes(v),
            Message::Sugestoes(..) => {}
            Message::Sobre(id, temporada, v) => {
                if let Some(d) = achar_detalhe(&mut self.detalhe, &mut self.passos, id) {
                    d.sobre.insert(temporada, v);
                }
            }
            Message::Filtros => self.filtrar_titulos(),
            Message::ChaveRecusada => {
                self.avisar(
                    "O TMDB não aceitou a chave guardada em Ajustes. Os filtros usam só o que vem na lista.".into(),
                );
            }
        }
        if self.pagina != Pagina::Ajustes {
            self.busca_das_saidas = None;
        } else if self.busca_das_saidas.is_none() {
            self.busca_das_saidas = Some(context.set_timeout(Duration::ZERO, Message::ProcurarSaidas));
        }
        // Enquanto algo toca, a rede é do vídeo.
        self.tmdb.pausa.store(self.player.is_some(), Relaxed);
        let no_inicio = self.pagina == Pagina::Inicio && self.detalhe.is_none() && self.player.is_none();
        if no_inicio && !so_player && !self.carregando {
            self.recomendar(context);
        }
    }

    fn view(&self, _: &(), context: &mut ViewContext<Self>) -> View {
        let e = context.sender();
        context.window_title("SharkTV");
        let video = self.player.as_ref().filter(|p| p.tela.is_some());
        context.window_visuals(
            WindowVisuals::new()
                .client_size(TAMANHO.0, TAMANHO.1)
                .constraints(WindowConstraints {
                    min_width: Some(MINIMO.0),
                    min_height: Some(MINIMO.1),
                    max_width: None,
                    max_height: None,
                })
                .backdrop(SystemBackdrop::Mica)
                // Sobre o vídeo, sempre preto, os controles claros são os legíveis.
                .theme(if video.is_some() {
                    WindowTheme::Dark
                } else {
                    WindowTheme::System
                }),
        );
        context.on_window_size(context.callback(|t: WindowSize| Message::Tamanho(t.width, t.height)));
        context.on_color_scheme(context.callback(Message::Esquema));

        let cheia = video.is_some_and(|p| p.cheia || p.pequena);
        let mut camadas = Vec::new();
        if !cheia {
            camadas.push(keyed("barra", self.barra_de_titulo(video.is_some(), &e)));
        }
        camadas.push(keyed(
            "corpo",
            Border::new()
                .grid_row(1)
                .opacity(if video.is_some() { 0.0 } else { 1.0 })
                .is_hit_test_visible(video.is_none())
                .content(self.moldura(&e)),
        ));
        if let Some(t) = &self.player {
            if t.tela.is_some() {
                camadas.push(keyed(
                    "video",
                    self.tela_do_video(t, context).grid_row(1).grid_row_span(2),
                ));
            } else {
                camadas.push(keyed("radio", self.barra_da_radio(t, &e).grid_row(2)));
            }
        }
        if let Some(l) = self.cartao_do_lembrete(&e) {
            camadas.push(keyed("lembrete", l.grid_row(1)));
        }
        let com_video = video.is_some();
        let pode_voltar = self.pode_voltar();
        Border::new()
            .on_preview_key_down(RoutedCallback::new(move |i: KeyEventInfo| {
                let ctrl = i.modifiers.contains(InputModifiers::CONTROL);
                let m = match i.key {
                    VirtualKey::F if ctrl && !com_video => Message::FocarBusca,
                    VirtualKey::ESCAPE if !com_video && pode_voltar => Message::Acao(Acao::Voltar),
                    k if com_video && !ctrl => match tocador::tecla(k) {
                        Some(c) => Message::Acao(Acao::Player(c)),
                        None => return false,
                    },
                    _ => return false,
                };
                e.send(m)
            }))
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                    .keyed_children(camadas),
            )
            .into()
    }
}

impl Janela {
    fn pode_voltar(&self) -> bool {
        self.detalhe.is_some()
            || self.artista.is_some()
            || self.pagina == Pagina::Busca
            || self.pagina.volta_ao_inicio()
    }

    fn barra_de_titulo(&self, com_video: bool, e: &Enviar) -> TitleBar {
        let marca = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(12.0)
            .margin(Thickness::new(16.0, 0.0, 0.0, 0.0))
            .vertical_alignment(VerticalAlignment::Center)
            .children((
                Image::new()
                    .source_data(EncodedImage::from_static(include_bytes!(
                        "../../assets/sharktv-mini.png"
                    )))
                    .width(20.0)
                    .height(20.0),
                texto("SharkTV", LEGENDA),
            ));
        let b = TitleBar::new()
            .preferred_height(WindowTitleBarHeight::Tall)
            .is_back_button_visible(com_video || self.pode_voltar())
            .on_back_requested(ao(e, Acao::Voltar))
            .left_header(marca);
        let largura = (self.largura - 560.0).clamp(200.0, 600.0);
        b.content(
            TextBox::new()
                .width(largura)
                .opacity(if com_video { 0.0 } else { 1.0 })
                .is_enabled(!com_video)
                .element_ref(&self.campo_busca)
                .automation_name("Pesquisar")
                .placeholder_text("Pesquisar canais, filmes e séries")
                .text(&self.busca)
                .on_text_changed(e.callback(|t: Rc<str>| Message::Digitou(t.to_string()))),
        )
    }

    /// Navegação à esquerda e a página, refeitas só quando algo delas muda.
    fn moldura(&self, e: &Enviar) -> View {
        let mut pronta = self.pronta.borrow_mut();
        if let Some((v, tela)) = &*pronta
            && *v == self.versao
        {
            return tela.clone();
        }
        let c = cores(self.esquema);
        let mut partes = Vec::new();
        let mut topo = Vec::new();
        if let Some(v) = self.faixa_da_versao(&c, e) {
            topo.push(keyed("versao", v));
        }
        if let Some((peso, a)) = self.avisos.first() {
            topo.push(keyed(
                "aviso",
                InfoBar::new()
                    .margin(Thickness::new(MARGEM, 16.0, MARGEM, 0.0))
                    .is_open(true)
                    .severity(*peso)
                    .message(a)
                    .on_closed(ao(e, Acao::FecharAviso)),
            ));
        }
        if !topo.is_empty() {
            partes.push(keyed("topo", StackPanel::new().keyed_children(topo)));
        }
        let (chave, corpo) = match (&self.detalhe, &self.artista) {
            (Some(d), _) => (format!("t{}", d.id), self.pagina_do_titulo(d, e)),
            (None, Some(a)) => (format!("p{}", a.id), self.pagina_do_artista(a, e)),
            (None, None) => (format!("{:?}", self.pagina), self.corpo(e)),
        };
        partes.push(keyed(
            "pagina",
            Grid::new().grid_row(1).keyed_children([keyed(chave, corpo)]),
        ));
        let tela: View = Grid::new()
            .columns([GridLength::Pixel(LATERAL), GridLength::STAR])
            .children((
                self.lateral(&c, e),
                Border::new()
                    .grid_column(1)
                    .background(c.camada)
                    .border_brush(ThemeBrush::CardStroke)
                    .border_thickness(Thickness::new(1.0, 1.0, 0.0, 0.0))
                    .corner_radius(CornerRadius::new(CANTO, 0.0, 0.0, 0.0))
                    .content(
                        Grid::new()
                            .rows([GridLength::Auto, GridLength::STAR])
                            .keyed_children(partes),
                    ),
            ))
            .into();
        *pronta = Some((self.versao, tela.clone()));
        tela
    }

    fn lateral(&self, c: &Cores, e: &Enviar) -> Grid {
        // Na busca, nenhuma fica marcada.
        let atual = if self.pagina.volta_ao_inicio() {
            Pagina::Inicio
        } else {
            self.pagina
        };
        let botao = |p: Pagina, g: &str, nome: &str| {
            let marcado = atual == p;
            let desenho = icone(g, 20.0);
            let desenho = if marcado {
                desenho.foreground(ThemeBrush::Accent)
            } else {
                desenho
            };
            let rotulo = texto(nome, 11.0).horizontal_alignment(HorizontalAlignment::Center);
            let rotulo = if marcado { rotulo } else { rotulo.foreground(c.fraco) };
            Grid::new().width(64.0).height(60.0).children((
                Border::new()
                    .background(if marcado { c.marcado } else { Color::transparent() })
                    .corner_radius(4.0),
                Border::new()
                    .background(ThemeBrush::Accent)
                    .opacity(if marcado { 1.0 } else { 0.0 })
                    .corner_radius(1.5)
                    .width(3.0)
                    .height(18.0)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .vertical_alignment(VerticalAlignment::Center),
                Button::new()
                    .style(ButtonStyle::Subtle)
                    .padding(0.0)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .vertical_alignment(VerticalAlignment::Stretch)
                    .automation_name(nome)
                    .on_click(ao(e, Acao::Ir(p)))
                    .content(StackPanel::new().spacing(4.0).children((desenho, rotulo))),
            ))
        };
        let coluna = |v: VerticalAlignment| {
            StackPanel::new()
                .spacing(4.0)
                .margin(Thickness::new(4.0, 4.0, 4.0, 8.0))
                .vertical_alignment(v)
        };
        Grid::new().children((
            coluna(VerticalAlignment::Top).children((
                botao(Pagina::Inicio, glifo::INICIO, "Início"),
                botao(Pagina::Vivo, glifo::VIVO, "Ao vivo"),
                botao(Pagina::Filmes, glifo::FILMES, "Filmes"),
                botao(Pagina::Series, glifo::SERIES, "Séries"),
                botao(Pagina::Eventos, glifo::EVENTOS, "Eventos"),
                botao(Pagina::Radios, glifo::RADIOS, "Rádios"),
            )),
            coluna(VerticalAlignment::Bottom).children((
                botao(Pagina::Favoritos, glifo::CORACAO, "Favoritos"),
                botao(Pagina::Ajustes, glifo::AJUSTES, "Ajustes"),
            )),
        ))
    }

    fn agir(&mut self, a: Acao, context: &ComponentContext<Self>) {
        match a {
            Acao::Ir(p) => {
                self.fechar_titulos();
                self.busca.clear();
                if p != self.antes {
                    (self.secao, self.periodo, self.nota) = (Secao::Todas, 0, 0);
                    self.genero.clear();
                    self.filtro_favoritos.clear();
                    self.guia_inicio = 0;
                    self.adicionando = false;
                }
                self.pagina = p;
                self.antes = p;
                self.filtrar_titulos();
                if p == Pagina::Eventos {
                    self.buscar_placares(context);
                }
                if p == Pagina::Vivo && self.aba_vivo == 2 {
                    self.ler_gravados();
                }
                self.acompanhar_gravacoes(context);
            }
            Acao::Voltar => {
                if self.player.as_ref().is_some_and(|p| p.tela.is_some()) {
                    self.fechar_player();
                    return;
                }
                let tinha_pagina = self.detalhe.take().is_some() | self.artista.take().is_some();
                match self.passos.pop() {
                    Some(Passo::Titulo(d)) => self.detalhe = Some(*d),
                    Some(Passo::Artista(a)) => self.artista = Some(a),
                    None => {}
                }
                if tinha_pagina {
                    return;
                }
                if self.pagina == Pagina::Busca {
                    self.busca.clear();
                    self.pagina = self.antes;
                } else if self.pagina.volta_ao_inicio() {
                    self.pagina = Pagina::Inicio;
                }
            }
            Acao::Abrir(tipo, nome) => self.abrir_titulo(tipo, nome, context),
            Acao::Pessoa(p) => {
                self.deixar_para_tras();
                self.pedidos += 1;
                let (id, codigo, chave) = (self.pedidos, p.codigo, self.dados.chave_tmdb.clone());
                context.spawn_background(move |_| Message::Obras(id, notas::obras_de(codigo, &chave).ok()));
                self.artista = Some(Artista {
                    id,
                    pessoa: p,
                    obras: None,
                    capas: Vec::new(),
                });
            }
            Acao::Continuar(tipo, nome) => {
                self.abrir_titulo(tipo, nome, context);
                if let Some(d) = &mut self.detalhe {
                    d.retomar = true;
                }
            }
            Acao::Esquecer(tipo, nome) => self.mudar_dados(|d| d.esquecer(tipo, &nome)),
            Acao::Assistir(nome) => {
                if let Some(c) = self.canais.iter().find(|c| c.nome == nome).cloned() {
                    if self.lembrete.as_ref().is_some_and(|l| l.0.canal == nome) {
                        self.lembrete = None;
                    }
                    self.mudar_dados(|d| d.marcar_canal(&nome));
                    self.tocar(Item::Canal(c), 0, context);
                }
            }
            Acao::Ouvir(nome) => {
                if let Some(r) = self.radios.iter().find(|r| r.nome == nome).cloned() {
                    self.tocar(Item::Radio(r), 0, context);
                }
            }
            Acao::TocarTitulo(ep, continuar) => self.tocar_titulo(ep, continuar, context),
            Acao::Favoritar(f) => self.mudar_dados(|d| d.alternar_favorito(f)),
            Acao::Virar(fileira, inicio) => _ = self.viradas.insert(fileira, inicio),
            Acao::Categoria(c) => {
                self.categoria = c;
                self.filtrar_canais();
            }
            Acao::Genero(g) => {
                self.genero = g;
                self.filtrar_titulos();
            }
            Acao::Secao(s) => {
                self.secao = s;
                self.filtrar_titulos();
            }
            Acao::Periodo(i) => {
                self.periodo = i;
                self.filtrar_titulos();
            }
            Acao::Nota(i) => {
                self.nota = i;
                self.filtrar_titulos();
            }
            Acao::Ordem(i) => {
                self.ordem = i;
                self.filtrar_titulos();
            }
            Acao::AbrirFormulario(sim) => {
                self.adicionando = sim;
                self.formulario = Formulario::default();
            }
            Acao::AbaVivo(i) => {
                self.aba_vivo = i;
                if i == 2 {
                    self.ler_gravados();
                }
                self.acompanhar_gravacoes(context);
            }
            Acao::Marcar(m) => self.marcar(m, context),
            Acao::Desmarcar(canal, inicio) => {
                self.mudar_dados(|d| d.desmarcar(&canal, inicio));
                self.conferir_marcados(context);
            }
            Acao::FecharLembrete => self.lembrete = None,
            Acao::Seguir(canal, nome, sim) => self.seguir(&canal, &nome, sim, context),
            Acao::AoFechar(a) => self.mudar_dados(|d| d.ao_fechar = a),
            Acao::PararGravacao(id) => self.parar_gravacao(id),
            Acao::AbrirGravado(c) => self.abrir_gravado(c, context),
            Acao::PastaDeGravacoes => sistema::abrir_pasta(&sistema::pasta_de_gravacoes()),
            Acao::ReverCanal(m) => self.mudar_dados(|d| d.rever_canal = m),
            Acao::PularAberturas(sim) => {
                if sim != self.dados.pular_aberturas {
                    self.mudar_dados(|d| d.pular_aberturas = sim);
                }
            }
            Acao::HoraDoGuia(t) => self.guia_inicio = t,
            Acao::AbaEventos(i) => self.eventos.aba = i,
            Acao::SoMeusCanais(sim) => self.eventos.todos = !sim,
            Acao::FiltroFavoritos(t) => self.filtro_favoritos = t,
            Acao::OrdemFavoritos(i) => self.ordem_favoritos = i,
            Acao::Visto(tipo, nome, episodio, sim) => self.mudar_dados(|d| {
                d.marcar_visto(tipo, &nome, episodio, sim);
                if sim && d.progresso(tipo, &nome).is_some_and(|p| p.episodio == episodio) {
                    d.esquecer(tipo, &nome);
                }
            }),
            Acao::TemporadaVista(sim) => {
                if let Some(d) = &self.detalhe {
                    let (tipo, nome) = (d.capa.tipo, d.capa.nome.clone());
                    let v: Vec<_> = d.episodios(d.temporada).map(|e| (e.temporada, e.numero)).collect();
                    self.mudar_dados(|d| v.into_iter().for_each(|e| d.marcar_visto(tipo, &nome, Some(e), sim)));
                }
            }
            Acao::Pagina(url) => sistema::abrir_pagina(&url),
            Acao::Legenda(l) => self.mudar_dados(|d| d.legenda = l),
            Acao::ChaveTmdb(t) => self.chave = t,
            Acao::GuardarChave => {
                let chave = self.chave.trim().to_string();
                self.recado(
                    if chave.is_empty() {
                        "Chave do TMDB apagada."
                    } else {
                        "Chave do TMDB guardada."
                    }
                    .into(),
                );
                self.mudar_dados(|d| d.chave_tmdb = chave);
                self.buscar_filtros(context);
            }
            Acao::Exportar => {
                let (h, texto) = (self.janela, self.dados.exportar().map_err(|e| e.to_string()));
                let envio = context.completion();
                context.spawn_background(move |_| {
                    if let Some(c) = sistema::escolher_arquivo(h, Arquivo::GuardarCopia) {
                        let r = texto.and_then(|t| std::fs::write(&c, t).map_err(|e| e.to_string()));
                        _ = envio.complete(Message::Exportou(r.map(|()| c.to_string_lossy().into_owned())));
                    }
                    Message::Nada
                });
            }
            Acao::Importar => {
                let h = self.janela;
                context.spawn_background(move |_| match sistema::escolher_arquivo(h, Arquivo::AbrirCopia) {
                    Some(c) => Message::Importou(std::fs::read_to_string(c).map_err(|e| e.to_string())),
                    None => Message::Nada,
                });
            }
            Acao::Aba(i) => self.aba = i,
            Acao::Versao(v) => {
                if let Some(d) = &mut self.detalhe {
                    d.versao = v;
                }
            }
            Acao::Temporada(t) => {
                if let Some(d) = &mut self.detalhe {
                    d.temporada = t;
                    let id = d.id;
                    self.buscar_episodios(id, context);
                }
            }
            Acao::Formulario(f) => self.formulario = f,
            Acao::EscolherArquivo => {
                let h = self.janela;
                context.spawn_background(move |_| Message::Arquivo(sistema::escolher_arquivo(h, Arquivo::Lista)));
            }
            Acao::AdicionarLista => {
                if let Some(l) = self.formulario.lista() {
                    self.formulario = Formulario::default();
                    self.adicionando = false;
                    self.mudar_dados(|d| {
                        if !d.listas.contains(&l) {
                            d.listas.push(l);
                        }
                    });
                    self.carregar(context);
                }
            }
            Acao::RemoverLista(i) => {
                if i < self.dados.listas.len() {
                    self.mudar_dados(|d| _ = d.listas.remove(i));
                    biblioteca::limpar();
                    self.carregar(context);
                }
            }
            Acao::Atualizar => self.carregar(context),
            Acao::Saida(s) => {
                if let Some(t) = &self.player {
                    t.player.saida(s.as_ref().map(|s| s.id.clone()));
                }
                self.mudar_dados(|d| d.saida = s);
            }
            Acao::Altura(a) => self.mudar_dados(|d| d.altura_maxima = a),
            Acao::Adulto(sim) => {
                if sim != self.dados.mostrar_adulto {
                    self.mudar_dados(|d| d.mostrar_adulto = sim);
                    self.carregar(context);
                }
            }
            Acao::LimparHistorico => self.mudar_dados(|d| {
                d.continuar.clear();
                d.ultimo_canal = None;
                d.canal_anterior = None;
                d.fontes_boas.clear();
            }),
            Acao::ProcurarVersao => self.procurar_versao(true, context),
            Acao::Instalar => self.atualizar_app(context),
            Acao::AdiarVersao => self.adiada = true,
            Acao::AvisarVersao(sim) => {
                if sim != self.dados.procurar_versao {
                    self.mudar_dados(|d| d.procurar_versao = sim);
                    self.procurar_versao(false, context);
                }
            }
            Acao::FecharAviso => {
                if !self.avisos.is_empty() {
                    self.avisos.remove(0);
                }
            }
            Acao::Player(c) => self.controlar(c, context),
        }
    }

    fn mudar_dados(&mut self, f: impl FnOnce(&mut Dados)) {
        f(Rc::make_mut(&mut self.dados));
        self.versao += 1;
        self.salvar();
    }

    fn guardar_volume(&mut self) {
        if self.volume_novo.take().is_some() {
            self.salvar();
        }
    }

    fn salvar(&mut self) {
        if let Err(e) = self.dados.salvar() {
            self.avisar(format!("Não foi possível guardar os seus dados: {e}."));
        }
    }

    /// Fechar, no botão da janela, só esconde; o ícone perto do relógio traz de volta ou encerra.
    fn da_bandeja(&mut self, p: Pedido) {
        let fica = match self.dados.ao_fechar {
            AoFechar::Ficar => true,
            AoFechar::SeMarcado => {
                !(self.dados.marcados.is_empty() && self.dados.seguidas.is_empty() && self.gravacoes.is_empty())
            }
            AoFechar::Sair => false,
        };
        match p {
            Pedido::Abrir => bandeja::mostrar(self.janela, true),
            Pedido::Fechar if fica => {
                self.fechar_player();
                if !bandeja::esconder(self.janela, &self.situacao()) {
                    bandeja::sair(self.janela);
                } else if !self.dados.avisou_relogio && aviso::ligado() {
                    self.mudar_dados(|d| d.avisou_relogio = true);
                    _ = aviso::mostrar(
                        "O SharkTV continua perto do relógio",
                        "Assim ele avisa e grava na hora. Para encerrar, clique no ícone com o botão direito.",
                        None,
                        || (),
                    );
                }
            }
            Pedido::Fechar | Pedido::Sair => bandeja::sair(self.janela),
        }
    }

    fn avisar(&mut self, t: String) {
        if !self.avisos.iter().any(|a| a.1 == t) {
            self.avisos.push((InfoBarSeverity::Warning, t));
        }
        self.versao += 1;
    }

    /// Confirmação do que acabou de ser pedido: aparece na frente e substitui a anterior.
    fn recado(&mut self, t: String) {
        self.avisos.retain(|a| a.0 != InfoBarSeverity::Success);
        self.avisos.insert(0, (InfoBarSeverity::Success, t));
        self.versao += 1;
    }

    /// Consulta o GitHub: quando o usuário pede ou, se ele deixou, uma vez por dia. A cópia do instalador se
    /// atualiza sozinha, sem passar por aqui.
    fn procurar_versao(&mut self, pedida: bool, context: &ComponentContext<Self>) {
        let livre = matches!(
            self.novidade,
            Novidade::Nenhuma | Novidade::EmDia | Novidade::Nova(_) | Novidade::Falhou(_)
        );
        let hora = self.dados.procurar_versao && Instant::now() >= self.proxima_consulta;
        if !livre || !(pedida || hora && !atualizacao::instalado()) {
            return;
        }
        self.proxima_consulta = Instant::now() + CONSULTA;
        if pedida {
            self.novidade = Novidade::Procurando;
        }
        context.spawn_background(move |_| Message::Versao(atualizacao::procurar().map_err(|e| e.to_string()), pedida));
    }

    /// Com a janela escondida e nada gravando nem para começar, a versão baixada entra sem ninguém notar.
    fn trocar_escondido(&mut self, context: &ComponentContext<Self>) {
        let logo = sistema::agora() + 15 * 60;
        if bandeja::escondida()
            && self.dados.procurar_versao
            && self.gravacoes.is_empty()
            && self.dados.marcados.iter().all(|m| m.inicio > logo)
            && Instant::now() >= self.proxima_consulta
            // A janela pisca ao voltar para perto do relógio.
            && sistema::parado()
            && atualizacao::espera_a_vez()
        {
            // Se não der certo, tenta de novo mais tarde.
            self.proxima_consulta = Instant::now() + CONSULTA_FALHOU;
            context.spawn_background(|_| {
                _ = atualizacao::trocar_escondido();
                Message::Nada
            });
        }
    }

    fn versao_chegou(&mut self, r: std::result::Result<Option<Nova>, String>, pedida: bool) {
        // A consulta automática não atrapalha um download pedido enquanto ela corria.
        if matches!(
            self.novidade,
            Novidade::Baixando(..) | Novidade::Pronta(..) | Novidade::Instalando
        ) {
            return;
        }
        match r {
            Ok(Some(n)) => {
                self.adiada &= matches!(&self.novidade, Novidade::Nova(v) if *v == n);
                self.novidade = Novidade::Nova(n);
            }
            Ok(None) => self.novidade = Novidade::EmDia,
            Err(e) => {
                self.proxima_consulta = Instant::now() + CONSULTA_FALHOU;
                // Sem ninguém ter pedido, a falha não interessa: tenta de novo mais tarde.
                if pedida {
                    self.novidade = Novidade::Falhou(e);
                }
            }
        }
    }

    fn atualizar_app(&mut self, context: &ComponentContext<Self>) {
        match self.novidade.clone() {
            Novidade::Nova(n) if n.instalavel() => {
                self.adiada = false;
                self.novidade = Novidade::Baixando(n.clone(), 0);
                let envio = context.completion();
                context.spawn_background(move |_| {
                    let r = n.baixar(|p| _ = envio.clone().complete(Message::Baixou(p)));
                    Message::Instalador(r.map_err(|e| e.to_string()))
                });
            }
            Novidade::Nova(_) => sistema::abrir_pagina(atualizacao::PAGINA),
            Novidade::Pronta(_, c) => self.instalar(&c),
            _ => {}
        }
    }

    fn baixou(&mut self, r: std::result::Result<PathBuf, String>) {
        let Novidade::Baixando(n, _) = self.novidade.clone() else {
            return;
        };
        match r {
            // Instalar fecha o app: com um vídeo aberto ou uma gravação, quem decide a hora é o usuário.
            Ok(c) if self.player.is_some() || !self.gravacoes.is_empty() => self.novidade = Novidade::Pronta(n, c),
            Ok(c) => self.instalar(&c),
            Err(e) => {
                self.novidade = Novidade::Nova(n);
                self.avisar(format!("Não foi possível baixar a atualização: {e}."));
            }
        }
    }

    fn instalar(&mut self, instalador: &std::path::Path) {
        self.novidade = match atualizacao::instalar(instalador) {
            Ok(()) => Novidade::Instalando,
            Err(e) => Novidade::Falhou(format!("o instalador não abriu ({})", e.kind())),
        };
    }

    fn importar(&mut self, r: std::result::Result<String, String>, context: &ComponentContext<Self>) {
        let mut novos = (*self.dados).clone();
        match r.and_then(|t| novos.importar(&t).map_err(|e| e.to_string())) {
            Ok(listas) => {
                self.mudar_dados(|d| *d = novos);
                if listas {
                    self.carregar(context);
                }
                self.recado("Cópia importada e somada ao que você já tinha.".into());
            }
            Err(e) => self.avisar(format!("Não foi possível importar: {e}.")),
        }
    }

    fn buscar_placares(&mut self, context: &ComponentContext<Self>) {
        let e = &mut self.eventos;
        if e.buscando || e.quando.is_some_and(|q| q.elapsed() < PLACAR) {
            return;
        }
        e.buscando = true;
        let agora = sistema::agora();
        context.spawn_background(move |_| Message::Placares(jogos::placares(agora)));
    }

    fn arrumar_jogos(&mut self) {
        if self.eventos.quando.is_some() {
            let v = jogos::juntar(
                self.eventos.placares.clone(),
                &self.guia,
                &self.canais,
                sistema::agora(),
            );
            self.eventos.jogos = Rc::new(v);
        }
    }

    fn carregar(&mut self, context: &ComponentContext<Self>) {
        self.carga += 1;
        self.carregado = Instant::now();
        self.avisos.clear();
        self.versao += 1;
        self.carregando = !self.dados.listas.is_empty();
        if !self.carregando {
            self.canais = Rc::default();
            self.radios = Rc::default();
            self.titulos = Rc::default();
            self.guia = Rc::default();
            self.fichas = Arc::default();
            self.detalhes = Rc::default();
            self.destaques.clear();
            self.arrumar();
            return;
        }
        let (n, listas, adulto) = (self.carga, self.dados.listas.clone(), self.dados.mostrar_adulto);
        // Listas removidas não mandam mais nada, então o que era só delas sai aqui.
        let tem_saimo = listas.iter().any(|l| matches!(l, Lista::Saimo { .. }));
        if !tem_saimo {
            self.radios = Rc::default();
            self.guia = Rc::default();
            self.fichas = Arc::default();
            self.detalhes = Rc::default();
            self.destaques.clear();
        }
        let envio = context.completion();
        context.spawn_background(move |_| {
            biblioteca::carregar(&listas, adulto, &|p| _ = envio.clone().complete(Message::Parte(n, p)));
            Message::Carregou(n)
        });
    }

    fn receber(&mut self, p: Parte, context: &ComponentContext<Self>) {
        match p {
            Parte::Canais(c) => self.canais = Rc::new(c),
            Parte::Radios(r) => self.radios = Rc::new(r),
            Parte::Titulos(t) => {
                self.titulos = Rc::new(t);
                self.acertar_nomes();
            }
            Parte::Guia(g) => {
                self.guia = Rc::new(g);
                self.arrumar_jogos();
                return;
            }
            Parte::Destaques(d) => {
                self.destaques = d;
                return;
            }
            Parte::Fichas(f) => {
                self.fichas = f;
                if let Some(id) = self.detalhe.as_ref().map(|d| d.id) {
                    self.buscar_episodios(id, context);
                }
            }
            Parte::Detalhes(d) => self.detalhes = Rc::new(d),
            Parte::Aviso(a) => {
                self.avisar(a);
                return;
            }
        }
        self.arrumar();
    }

    /// O que foi guardado com o nome de uma versão repetida passa para o do título em que ela está.
    fn acertar_nomes(&mut self) {
        let d = &self.dados;
        let mut usados: HashSet<(bool, &str)> = HashSet::new();
        usados.extend(d.continuar.iter().map(|p| (p.tipo.eh_serie(), p.titulo.as_str())));
        usados.extend(d.vistos.iter().map(|v| (v.serie, v.titulo.as_str())));
        usados.extend(d.favoritos.iter().filter_map(|f| match f.grupo {
            nucleo::dados::Grupo::Titulo(t) => Some((t.eh_serie(), f.nome.as_str())),
            _ => None,
        }));
        for t in self.titulos.iter() {
            usados.remove(&t.chave());
        }
        if usados.is_empty() {
            return;
        }
        let mut trocas = Vec::new();
        for t in self.titulos.iter() {
            let serie = t.tipo.eh_serie();
            for a in t.apelidos().filter(|a| usados.contains(&(serie, *a))) {
                trocas.push((serie, a.to_string(), t.nome.to_string()));
            }
        }
        if !trocas.is_empty() {
            self.mudar_dados(|d| trocas.iter().for_each(|(serie, de, para)| d.renomear(*serie, de, para)));
        }
    }

    /// Nomes e resumos da temporada aberta.
    fn buscar_episodios(&mut self, id: u32, context: &ComponentContext<Self>) {
        let chave = self.dados.chave_tmdb.clone();
        let Some(d) = achar_detalhe(&mut self.detalhe, &mut self.passos, id) else {
            return;
        };
        if chave.is_empty() || d.todos().is_empty() || d.sobre.contains_key(&d.temporada) {
            return;
        }
        let Some(codigo) = self.fichas.codigo(d.capa.tipo, &d.capa.nome).or(d.info.codigo) else {
            return;
        };
        let temporada = d.temporada;
        d.sobre.insert(temporada, Vec::new());
        context.spawn_background(move |_| {
            Message::Sobre(
                id,
                temporada,
                notas::temporada(codigo, temporada, &chave).unwrap_or_default(),
            )
        });
    }

    /// Refaz filtros e busca sobre o acervo novo.
    fn arrumar(&mut self) {
        let mut c: Vec<String> = Vec::new();
        for x in self.canais.iter() {
            if !x.categoria.is_empty() && !c.contains(&x.categoria) {
                c.push(x.categoria.clone());
            }
        }
        // As categorias conhecidas seguem a ordem do formato; as outras vêm depois.
        c.sort_by_key(|c| CATEGORIAS.iter().position(|k| k == c).unwrap_or(usize::MAX));
        self.categorias = c;
        if !self.categorias.contains(&self.categoria) {
            self.categoria.clear();
        }
        self.filtrar_canais();
        self.filtrar_titulos();
        if self.pagina == Pagina::Busca {
            self.procurar();
        }
    }

    fn filtrar_canais(&mut self) {
        let v = (0..self.canais.len() as u32)
            .filter(|&i| self.categoria.is_empty() || self.canais[i as usize].categoria == self.categoria)
            .collect();
        self.canais_vistos = Rc::new(v);
    }

    /// Completa em segundo plano o que falta do TMDB para os filtros.
    fn buscar_filtros(&mut self, context: &ComponentContext<Self>) {
        // A busca anterior era de outra lista ou de outra chave.
        let vez = self.tmdb.parar();
        self.filtrar_titulos();
        let chave = self.dados.chave_tmdb.clone();
        if chave.is_empty() || self.titulos.is_empty() {
            return;
        }
        let pedidos = filtros::pedidos(&self.titulos, &self.fichas, &self.detalhes);
        let (estado, envio) = (Arc::clone(&self.tmdb), Mutex::new(context.completion()));
        context.spawn_background(move |_| {
            let avisar = || _ = nucleo::trancar(&envio).clone().complete(Message::Filtros);
            match filtros::atualizar(&estado, vez, pedidos, &chave, &avisar) {
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Message::ChaveRecusada,
                _ => Message::Nada,
            }
        });
    }

    fn filtrar_titulos(&mut self) {
        let series = match self.pagina {
            Pagina::Filmes => false,
            Pagina::Series => true,
            _ => return,
        };
        let (_, de, ate) = periodos().swap_remove(self.periodo);
        let nota = NOTAS[self.nota];
        let mut contagem: HashMap<String, usize> = HashMap::new();
        let mut v: Vec<(u32, Visto)> = Vec::new();
        let (mut marcas, mut com_detalhes) = (0, false);
        let filtros = (!self.dados.chave_tmdb.is_empty()).then(|| nucleo::trancar(&self.tmdb.filtros));
        for (i, t) in self.titulos.iter().enumerate() {
            if t.tipo.eh_serie() != series {
                continue;
            }
            let (d, generos) = filtros::ver(filtros.as_deref(), &self.fichas, &self.detalhes, t);
            marcas |= d.marcas;
            com_detalhes |= d.ano > 0 || d.nota > 0;
            if !(self.secao.serve(d.marcas) && d.nota >= nota && (de..=ate).contains(&d.ano)) {
                continue;
            }
            let mut tem = self.genero.is_empty();
            for g in generos.split(", ").filter(|g| !g.is_empty()) {
                tem |= g == self.genero;
                match contagem.get_mut(g) {
                    Some(n) => *n += 1,
                    None => _ = contagem.insert(g.to_string(), 1),
                }
            }
            if tem {
                v.push((i as u32, d));
            }
        }
        drop(filtros);
        (self.marcas, self.com_detalhes) = (marcas, com_detalhes);
        self.generos = contagem.into_iter().collect();
        if !self.genero.is_empty() && !self.generos.iter().any(|g| g.0 == self.genero) {
            // O gênero era da outra página.
            self.genero.clear();
            return self.filtrar_titulos();
        }
        // A lista já vem por nome, e as ordenações mantêm isso nos empates.
        match self.ordem {
            0 => {
                // Versões da mesma obra têm a mesma popularidade: só a de nome mais curto fica na frente.
                let mut vistas: HashMap<u32, u16> = HashMap::new();
                v.sort_by_cached_key(|(i, d)| (Reverse(d.popular), self.titulos[*i as usize].nome.len()));
                v.sort_by_cached_key(|(i, d)| {
                    let t = &self.titulos[*i as usize];
                    let vezes = match self.fichas.codigo(t.tipo, &t.nome) {
                        Some(c) => vistas.entry(c).and_modify(|n| *n += 1).or_insert(1),
                        None => &mut 1,
                    };
                    Reverse(d.popular / (*vezes).pow(2).max(1))
                });
            }
            2 => v.sort_by_key(|(_, d)| Reverse(d.ano)),
            3 => v.sort_by_key(|(_, d)| Reverse(d.nota)),
            _ => {}
        }
        self.titulos_vistos = Rc::new(v.into_iter().map(|x| x.0).collect());
    }

    fn procurar(&mut self) {
        let q = normalizar(&self.busca);
        if q.is_empty() {
            if self.pagina == Pagina::Busca {
                self.pagina = self.antes;
            }
            return;
        }
        if self.pagina != Pagina::Busca {
            self.antes = self.pagina;
            self.pagina = Pagina::Busca;
        }
        self.fechar_titulos();
        self.viradas.retain(|k, _| !k.starts_with("achados"));
        // Quem começa com o texto vem antes de quem só o contém.
        fn achar<'a>(q: &str, nomes: impl Iterator<Item = &'a str>) -> Vec<u32> {
            let mut v: Vec<(bool, u32)> = nomes
                .enumerate()
                .filter_map(|(i, n)| normalizar(n).find(q).map(|p| (p > 0, i as u32)))
                .collect();
            v.sort_unstable();
            v.truncate(MAXIMO_ACHADOS);
            v.into_iter().map(|x| x.1).collect()
        }
        self.achados = Achados {
            canais: achar(&q, self.canais.iter().map(|c| c.nome.as_str())),
            titulos: achar(&q, self.titulos.iter().map(|t| &*t.nome)),
            radios: achar(&q, self.radios.iter().map(|r| r.nome.as_str())),
        };
    }

    /// Episódio que o botão principal toca e se ele continua de onde parou. Um episódio já visto
    /// passa para o seguinte.
    fn proximo_episodio(&self) -> (Option<(u16, u16)>, bool) {
        let Some(d) = &self.detalhe else { return (None, false) };
        let (tipo, nome) = (d.capa.tipo, &d.capa.nome);
        let parou = self.dados.progresso(tipo, nome);
        if !tipo.eh_serie() {
            return (None, parou.is_some());
        }
        let onde = |e: &Episodio| (e.temporada, e.numero);
        let visto = |e: (u16, u16)| self.dados.eh_visto(tipo, nome, Some(e));
        let atual = parou.and_then(|p| p.episodio);
        if let Some(e) = atual.filter(|e| !visto(*e) && d.episodio(*e).is_some()) {
            return (Some(e), true);
        }
        let ultimo = atual.or_else(|| d.todos().iter().rev().map(onde).find(|e| visto(*e)));
        let seguinte = d.todos().iter().map(onde).find(|e| ultimo.is_none_or(|u| *e > u));
        (seguinte.or(d.todos().first().map(onde)), false)
    }

    fn abrir_titulo(&mut self, tipo: TipoTitulo, nome: String, context: &ComponentContext<Self>) {
        let t = biblioteca::achar(&self.titulos, tipo, &nome).cloned();
        let nome = t.as_ref().map_or(nome, |t| t.nome.to_string());
        self.pedidos += 1;
        let id = self.pedidos;
        let mut d = Detalhe {
            id,
            capa: Capa {
                tipo,
                nome,
                ano: String::new(),
                imagem: None,
                detalhe: String::new(),
                progresso: None,
            },
            conteudo: None,
            versao: String::new(),
            temporada: 1,
            retomar: false,
            info: Info::default(),
            respondido: self.dados.chave_tmdb.is_empty(),
            colecao: Vec::new(),
            parecidos: Vec::new(),
            sobre: HashMap::new(),
        };
        let procurado = Procurado {
            codigo: self.fichas.codigo(tipo, &d.capa.nome),
            nome: d.capa.nome.clone(),
            ano: t.as_ref().map(|t| t.ano.to_string()).unwrap_or_default(),
            serie: tipo.eh_serie(),
        };
        let chave = self.dados.chave_tmdb.clone();
        let envio = context.completion();
        context.spawn_background(move |_| {
            notas::buscar(&procurado, &chave, |i| _ = envio.clone().complete(Message::Info(id, i)));
            Message::Nada
        });
        match t {
            Some(t) => {
                d.capa = paginas::capa_de(&t);
                d.capa.tipo = tipo;
                context.spawn_background(move |_| {
                    Message::Conteudo(id, t.abrir().map(Arc::new).map_err(|e| e.to_string()))
                });
            }
            None => {
                d.conteudo = Some(Err(if self.carregando {
                    "As listas ainda estão carregando. Tente de novo em instantes.".into()
                } else {
                    "Este título não está mais nas suas listas.".into()
                }));
            }
        }
        self.deixar_para_tras();
        self.detalhe = Some(d);
        self.relacionar(id);
    }

    fn fechar_titulos(&mut self) {
        self.detalhe = None;
        self.artista = None;
        self.passos.clear();
    }

    /// Guarda a página aberta para o botão de voltar.
    fn deixar_para_tras(&mut self) {
        let passo = match (self.detalhe.take(), self.artista.take()) {
            (Some(mut d), _) => {
                d.retomar = false;
                Passo::Titulo(Box::new(d))
            }
            (None, Some(a)) => Passo::Artista(a),
            (None, None) => return,
        };
        if self.passos.len() == MAXIMO_PASSOS {
            self.passos.remove(0);
        }
        self.passos.push(passo);
        self.viradas
            .retain(|k, _| !["colecao", "elenco", "parecidos"].contains(&k.as_str()));
    }

    /// Procura na lista os títulos da mesma coleção e os parecidos: primeiro os recomendados pelo
    /// TMDB e, se forem poucos, os dos mesmos gêneros.
    fn relacionar(&mut self, id: u32) {
        let Some(d) = achar_detalhe(&mut self.detalhe, &mut self.passos, id).filter(|d| d.respondido) else {
            return;
        };
        let (tipo, nome) = (d.capa.tipo, d.capa.nome.as_str());
        let Some(este) = self.titulos.iter().position(|t| t.chave() == (tipo.eh_serie(), nome)) else {
            return;
        };
        let mut fora = vec![este as u32];
        // Outra versão deste título não é outro título.
        let codigo = self.fichas.codigo(tipo, nome).or(d.info.codigo);
        let outro = |i: &u32| {
            let t = &self.titulos[*i as usize];
            codigo.is_none() || self.fichas.codigo(t.tipo, &t.nome) != codigo
        };
        let mut separar = |mut v: Vec<u32>| {
            v.retain(|i| !fora.contains(i) && outro(i));
            fora.extend(&v);
            v
        };
        let da_colecao = d.info.colecao.as_ref().map_or(&[][..], |c| &c.1);
        let colecao = separar(relacionados::casar(&self.titulos, &self.fichas, da_colecao));
        let mut parecidos = separar(relacionados::casar(&self.titulos, &self.fichas, &d.info.recomendados));
        parecidos.truncate(MAXIMO_PARECIDOS);
        if parecidos.len() < MAXIMO_PARECIDOS / 2 {
            let nota = self.detalhes.de(tipo, nome).nota;
            let alvo = Alvo {
                titulo: &self.titulos[este],
                generos: &self
                    .fichas
                    .generos(tipo, nome)
                    .unwrap_or_else(|| d.info.generos.clone()),
                nota: if nota > 0 { nota } else { d.info.nota_tmdb },
            };
            parecidos.extend(relacionados::por_genero(
                &self.titulos,
                &self.fichas,
                &self.detalhes,
                &alvo,
                &fora,
                MAXIMO_PARECIDOS - parecidos.len(),
            ));
        }
        if parecidos.is_empty() {
            parecidos = relacionados::por_nome(&self.titulos, &self.fichas, &self.titulos[este], MAXIMO_PARECIDOS);
        }
        let capas = |v: Vec<u32>| v.iter().map(|&i| paginas::capa_de(&self.titulos[i as usize])).collect();
        d.colecao = capas(colecao);
        d.parecidos = capas(parecidos);
    }
}

/// Fechar a janela no meio de um filme também guarda o ponto, e as gravações são encerradas em ordem.
impl Drop for Janela {
    fn drop(&mut self) {
        self.salvar_ponto();
        self.guardar_volume();
        self.gravacoes.iter().for_each(|g| g.1.parar());
        self.gravacoes.iter().for_each(|g| g.1.esperar(Duration::from_secs(5)));
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn filtro_de_ano_cobre_tudo() {
        let p = periodos();
        for ano in [1950, 1979, 1980, 1999, 2000, 2015, 2019] {
            assert_eq!(p[1..].iter().filter(|p| (p.1..=p.2).contains(&ano)).count(), 1, "{ano}");
        }
        assert!(p.iter().any(|p| p.0 == "Anos 90") && p.iter().any(|p| p.0 == "Anos 2000"));
    }

    #[test]
    fn duracoes() {
        assert_eq!(duracao(245), "4:05");
        assert_eq!(duracao(3753), "1:02:33");
    }
}
