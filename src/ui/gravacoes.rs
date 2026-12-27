//! Gravações, programas marcados e avisos na hora.

use super::paginas::{pagina, recado, rolagem};
use super::tema::*;
use super::tocador::Item;
use super::{Acao, Enviar, Janela, Message, ao, duracao};
use crate::{aviso, bandeja, sistema};
use nucleo::dados::Marcado;
use nucleo::formato::{Canal, normalizar};
use nucleo::jogos;
use nucleo::player::{Gravacao, Gravar, SEGUNDO, Tempo};
use nucleo::seguidas;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows_reactor::*;

/// O aviso e a gravação começam um pouco antes da hora do guia.
const ANTES: i64 = 60;
/// Programas ao vivo costumam passar do horário.
const DEPOIS: i64 = 180;
/// Por quanto tempo o lembrete fica na janela.
const LEMBRETE: Duration = Duration::from_secs(120);
/// Tamanho comum de uma hora de canal em 1080p, para dar uma ideia do espaço.
const POR_HORA: i64 = 2;
/// Quanto dura um jogo, com intervalo e acréscimos.
pub const JOGO: i64 = 2 * 3600 + 900;

/// Arquivo da pasta de gravações.
pub struct Gravado {
    pub caminho: PathBuf,
    pub nome: String,
    bytes: u64,
    quando: i64,
}

fn tamanho(b: u64) -> String {
    if b >= 1 << 30 {
        format!("{:.1} GB", b as f64 / f64::from(1 << 30)).replace('.', ",")
    } else {
        format!("{} MB", b >> 20)
    }
}

/// Nome aceito pelo Windows em um arquivo.
fn nome_de_arquivo(t: &str) -> String {
    let limpo: String = t
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let junto = limpo.split_whitespace().collect::<Vec<_>>().join(" ");
    junto
        .chars()
        .take(120)
        .collect::<String>()
        .trim_matches(['.', ' '])
        .into()
}

fn quando(m: i64) -> String {
    format!("{}, {}", super::grade::nome_do_dia(m), sistema::hora(m))
}

/// Opções de um programa que ainda vai passar. `segue` diz se todos os episódios dele são gravados;
/// um jogo não tem episódios.
pub fn opcoes(m: &Marcado, marcado: Option<&Marcado>, segue: Option<bool>) -> Vec<(String, Acao)> {
    let com = |gravar| Acao::Marcar(Marcado { gravar, ..m.clone() });
    let mut v = Vec::new();
    if marcado.is_none_or(|x| x.gravar) {
        v.push(("Avisar quando começar".to_string(), com(false)));
    }
    if marcado.is_none_or(|x| !x.gravar) {
        v.push((format!("Gravar de {}", m.canal), com(true)));
    }
    if let Some(x) = marcado {
        let nome = match (x.gravar, x.serie.is_empty()) {
            (true, true) => "Não gravar mais",
            (true, false) => "Não gravar este episódio",
            _ => "Tirar o aviso",
        };
        v.push((nome.into(), Acao::Desmarcar(m.canal.clone(), m.inicio)));
    }
    if let Some(s) = segue {
        let nome = if s {
            "Parar de gravar a série"
        } else {
            "Gravar todos os episódios"
        };
        v.push((nome.into(), Acao::Seguir(m.canal.clone(), m.nome.clone(), !s)));
    }
    v
}

/// Menu com uma ação em cada item.
pub fn menu_de_acoes(opcoes: Vec<(String, Acao)>, e: &Enviar) -> Menu {
    let itens: Vec<MenuItem> = opcoes
        .iter()
        .enumerate()
        .map(|(i, o)| MenuItem::item(i, o.0.as_str()))
        .collect();
    Menu::new(
        itens,
        e.callback(move |k: Key| match (0..opcoes.len()).find(|&i| Key::from(i) == k) {
            Some(i) => Message::Acao(opcoes[i].1.clone()),
            None => Message::Nada,
        }),
    )
}

/// O sinal de um programa marcado: sino para aviso, círculo para gravação.
pub fn sinal(m: &Marcado) -> &'static str {
    if m.gravar { glifo::GRAVAR } else { glifo::SINO }
}

impl Janela {
    /// A gravação em andamento deste canal.
    pub(super) fn gravando(&self, canal: &str) -> Option<&(u32, std::sync::Arc<Gravacao>)> {
        self.gravacoes
            .iter()
            .rev()
            .find(|g| g.1.canal == canal && !g.1.situacao().terminou)
    }

    pub(super) fn gravar(
        &mut self,
        canal: &Canal,
        programa: String,
        ate: Option<i64>,
        desde: Option<Tempo>,
        primeira: usize,
        context: &ComponentContext<Self>,
    ) {
        let agora = sistema::agora();
        let (ano, mes, dia) = jogos::data(sistema::dia(agora));
        let partes: Vec<&str> = [canal.nome.as_str(), programa.as_str()]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect();
        let base = nome_de_arquivo(&partes.join(" - "));
        let hora = sistema::hora(agora).replace(':', "h");
        let nome = format!("{base} - {ano:04}-{mes:02}-{dia:02} {hora}");
        let pasta = sistema::pasta_de_gravacoes();
        let arquivo = (1..)
            .map(|n| match n {
                1 => pasta.join(&nome),
                _ => pasta.join(format!("{nome} ({n})")),
            })
            .find(|c| {
                let mut c = c.clone().into_os_string();
                c.push(".mkv");
                !Path::new(&c).exists()
            })
            .unwrap_or_else(|| pasta.join(&nome));
        let envio = context.completion();
        self.pedidos += 1;
        let g = Gravacao::comecar(
            Gravar {
                canal: canal.nome.clone(),
                programa,
                fontes: nucleo::dados::tocaveis(&canal.fontes),
                primeira,
                altura_maxima: self.dados.altura_maxima,
                desde,
                ate,
                arquivo,
            },
            move || _ = envio.clone().complete(Message::Gravacoes),
        );
        self.gravacoes.push((self.pedidos, g));
        self.versao += 1;
        self.acompanhar_gravacoes(context);
    }

    pub(super) fn parar_gravacao(&mut self, id: u32) {
        if let Some(g) = self.gravacoes.iter().find(|g| g.0 == id) {
            g.1.parar();
        }
    }

    /// Alguma terminou, ou é hora de atualizar os números na tela.
    pub(super) fn gravacoes_mudaram(&mut self, context: &ComponentContext<Self>) {
        let (prontas, andando): (Vec<_>, Vec<_>) = std::mem::take(&mut self.gravacoes)
            .into_iter()
            .partition(|g| g.1.situacao().terminou);
        self.gravacoes = andando;
        for (_, g) in &prontas {
            let s = g.situacao();
            let nome = if g.programa.is_empty() { &g.canal } else { &g.programa };
            match (s.erro, s.caminho) {
                (None, _) => self.recado(format!("Gravação de {nome} guardada em Vídeos, na pasta SharkTV.")),
                (Some(e), None) => self.avisar(format!("Não foi possível gravar {nome}: {e}.")),
                (Some(e), Some(_)) => self.avisar(format!("A gravação de {nome} parou antes da hora: {e}.")),
            }
        }
        if !prontas.is_empty() {
            self.ler_gravados();
        }
        self.acompanhar_gravacoes(context);
        bandeja::dica(self.janela, &self.situacao());
    }

    pub(super) fn acompanhar_gravacoes(&mut self, context: &ComponentContext<Self>) {
        let a_vista = self.pagina == super::Pagina::Vivo && self.aba_vivo == 2 && self.detalhe.is_none();
        self._gravacoes = (a_vista && !self.gravacoes.is_empty())
            .then(|| context.set_timeout(Duration::from_secs(2), Message::Gravacoes));
    }

    pub(super) fn ler_gravados(&mut self) {
        let em_uso: Vec<PathBuf> = self.gravacoes.iter().filter_map(|g| g.1.situacao().caminho).collect();
        let pasta = std::fs::read_dir(sistema::pasta_de_gravacoes());
        let mut v: Vec<Gravado> = pasta
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| (e.path(), e.metadata()))
            .filter(|(c, _)| c.extension().is_some_and(|x| x == "mkv") && !em_uso.contains(c))
            .filter_map(|(caminho, m)| {
                let m = m.ok()?;
                let quando = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
                Some(Gravado {
                    nome: caminho.file_stem()?.to_string_lossy().into_owned(),
                    bytes: m.len(),
                    quando: quando.as_secs() as i64,
                    caminho,
                })
            })
            .collect();
        v.sort_by_key(|g| std::cmp::Reverse(g.quando));
        self.gravados = v;
    }

    pub(super) fn abrir_gravado(&mut self, caminho: PathBuf, context: &ComponentContext<Self>) {
        let nome = caminho.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        self.tocar(Item::Arquivo { nome, caminho }, 0, context);
    }

    pub(super) fn marcar(&mut self, m: Marcado, context: &ComponentContext<Self>) {
        self.recado(if m.gravar {
            format!("{} será gravado, com o SharkTV aberto ou perto do relógio.", m.nome)
        } else if aviso::ligado() {
            format!(
                "O Windows avisa quando {} for começar, com o SharkTV aberto ou perto do relógio.",
                m.nome
            )
        } else {
            format!(
                "As notificações do Windows estão desligadas: o aviso de {} aparece aqui, no SharkTV.",
                m.nome
            )
        });
        self.mudar_dados(|d| d.marcar(m));
        self.conferir_marcados(context);
    }

    /// Refaz as marcas das séries com o guia de agora.
    pub(super) fn acertar_series(&mut self) {
        if self.dados.seguidas.is_empty() {
            return;
        }
        let v = seguidas::marcados(&self.dados, &self.guia, sistema::agora(), sistema::fuso());
        if v != self.dados.marcados {
            self.mudar_dados(|d| d.marcados = v);
        }
    }

    pub(super) fn seguir(&mut self, canal: &str, nome: &str, sim: bool, context: &ComponentContext<Self>) {
        self.mudar_dados(|d| d.seguir(canal, nome, sim));
        if sim {
            // O que já está sendo gravado conta como feito.
            let agora = sistema::agora();
            if let Some(p) = self.guia.agora(canal, agora).0.filter(|p| p.2 == nome).cloned()
                && self.gravando(canal).is_some()
            {
                self.mudar_dados(|d| d.anotar_episodio(canal, nome, &seguidas::chaves(&p, sistema::fuso())));
            }
        }
        self.acertar_series();
        self.recado(if sim {
            let (n, horas) = self.por_vir(canal, nome);
            match n {
                0 => format!("{nome}: nenhum episódio novo no guia por enquanto. Os próximos serão gravados."),
                1 => format!("{nome}: 1 episódio no guia será gravado, e os próximos também."),
                _ => format!(
                    "{nome}: {n} episódios no guia serão gravados, cerca de {} GB, e os próximos também.",
                    (horas * POR_HORA).max(1)
                ),
            }
        } else {
            format!("{nome} não será mais gravado. O que já foi gravado fica.")
        });
        self.conferir_marcados(context);
    }

    /// Quantos episódios de uma série seguida estão marcados, e as horas somadas.
    fn por_vir(&self, canal: &str, nome: &str) -> (usize, i64) {
        let nome = normalizar(nome);
        let v = self.dados.marcados.iter();
        let v = v.filter(|m| !m.serie.is_empty() && m.canal == canal && normalizar(&m.nome) == nome);
        let (n, s) = v.fold((0, 0), |(n, s), m| (n + 1, s + m.fim - m.inicio + DEPOIS));
        (n, (s + 1800) / 3600)
    }

    /// Texto do ícone perto do relógio: o que grava ou o próximo marcado.
    pub(super) fn situacao(&self) -> String {
        if let Some((_, g)) = self.gravacoes.first() {
            let nome = if g.programa.is_empty() { &g.canal } else { &g.programa };
            let mais = match self.gravacoes.len() {
                1 => String::new(),
                n => format!(" e mais {}", n - 1),
            };
            return format!("SharkTV: gravando {nome}{mais}");
        }
        match self.dados.marcados.first() {
            Some(m) => format!("SharkTV: {}, {}", m.nome, quando(m.inicio).to_lowercase()),
            None => "SharkTV".into(),
        }
    }

    /// Avisa e grava o que chegou a hora, e volta a conferir na próxima.
    pub(super) fn conferir_marcados(&mut self, context: &ComponentContext<Self>) {
        let agora = sistema::agora();
        let espera_lista = self.canais.is_empty() && self.carregando;
        let (vencidos, faltam): (Vec<Marcado>, Vec<Marcado>) = self
            .dados
            .marcados
            .iter()
            .cloned()
            .partition(|m| m.inicio - ANTES <= agora && !(espera_lista && m.gravar && m.fim > agora));
        if !vencidos.is_empty() {
            self.mudar_dados(|d| d.marcados = faltam.clone());
        }
        for m in vencidos {
            if m.fim <= agora {
                if m.gravar {
                    self.avisar(format!(
                        "{} não foi gravado: o SharkTV estava fechado ou o computador, suspenso.",
                        m.nome
                    ));
                }
            } else if m.gravar {
                match self.canais.iter().find(|c| c.nome == m.canal).cloned() {
                    Some(c) => {
                        let primeira = self.fonte_inicial(&Item::Canal(c.clone()), &nucleo::dados::tocaveis(&c.fontes));
                        self.anotar_na_serie(&m.canal, m.inicio, &m.serie);
                        self.gravar(&c, m.nome, Some(m.fim + DEPOIS), None, primeira, context);
                    }
                    None => self.avisar(format!("{} não foi gravado: {} saiu da lista.", m.nome, m.canal)),
                }
            } else {
                let (envio, canal) = (context.completion(), m.canal.clone());
                let detalhe = if m.inicio > agora {
                    format!("Começa às {} em {}", sistema::hora(m.inicio), m.canal)
                } else {
                    format!("Já começou em {}", m.canal)
                };
                let clicou = move || _ = envio.clone().complete(Message::DoAviso(canal.clone()));
                if !aviso::ligado() || aviso::mostrar(&m.nome, &detalhe, Some("Assistir"), clicou).is_err() {
                    // Quem não está vendo a janela precisa de mais tempo para chegar nela.
                    let espera = if sistema::a_vista(self.janela) {
                        LEMBRETE
                    } else {
                        bandeja::mostrar(self.janela, false);
                        Duration::from_secs((m.fim - agora).clamp(120, 3600) as u64)
                    };
                    self.lembrete = Some((m, detalhe));
                    self._lembrete = Some(context.set_timeout(espera, Message::Acao(Acao::FecharLembrete)));
                    sistema::piscar(self.janela);
                }
            }
        }
        let falta = faltam.iter().map(|m| m.inicio - ANTES - agora).min();
        self._marcados = falta.map(|s| {
            let s = Duration::from_secs(s.clamp(5, 3600) as u64);
            context.set_timeout(s, Message::Marcados)
        });
        bandeja::dica(self.janela, &self.situacao());
    }

    /// Um episódio de série seguida, marcado por ela ou à mão, não é gravado de novo na reprise.
    pub(super) fn anotar_na_serie(&mut self, canal: &str, inicio: i64, chaves: &[u64]) {
        let p = self.guia.grade(canal).iter().find(|p| p.0 == inicio).cloned();
        let Some(p) = p.filter(|p| self.dados.segue(canal, &p.2)) else {
            return;
        };
        let novas = seguidas::chaves(&p, sistema::fuso());
        self.mudar_dados(|d| {
            d.anotar_episodio(canal, &p.2, chaves);
            d.anotar_episodio(canal, &p.2, &novas);
        });
    }

    /// O lembrete na própria janela, por cima até do vídeo.
    pub(super) fn cartao_do_lembrete(&self, e: &Enviar) -> Option<Border> {
        let (m, detalhe) = self.lembrete.as_ref()?;
        let ver = Acao::Assistir(m.canal.clone());
        Some(
            Border::new()
                .background(Color::argb(0xf2, 0x1c, 0x1c, 0x1c))
                .corner_radius(CANTO)
                .margin(Thickness::new(24.0, 16.0, 24.0, 0.0))
                .padding(Thickness::xy(16.0, 12.0))
                .max_width(560.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Top)
                .content(
                    Grid::new()
                        .column_spacing(16.0)
                        .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                        .children((
                            icone(glifo::SINO, 20.0).foreground(BRANCO),
                            StackPanel::new()
                                .grid_column(1)
                                .spacing(2.0)
                                .vertical_alignment(VerticalAlignment::Center)
                                .children((
                                    linha(&m.nome, CORPO)
                                        .font_weight(FontWeight::SEMI_BOLD)
                                        .foreground(BRANCO),
                                    linha(detalhe, LEGENDA).foreground(Color::rgb(0xe0, 0xe0, 0xe0)),
                                )),
                            StackPanel::new()
                                .grid_column(2)
                                .orientation(Orientation::Horizontal)
                                .spacing(8.0)
                                .children((
                                    Button::new()
                                        .style(ButtonStyle::Accent)
                                        .on_click(ao(e, ver))
                                        .content("Assistir"),
                                    Button::new()
                                        .style(ButtonStyle::Subtle)
                                        .width(36.0)
                                        .height(32.0)
                                        .padding(0.0)
                                        .automation_name("Fechar o lembrete")
                                        .on_click(ao(e, Acao::FecharLembrete))
                                        .content(icone(glifo::FECHAR, 14.0).foreground(BRANCO)),
                                )),
                        )),
                ),
        )
    }

    /// Como `Gravando 12:30 · 340 MB`.
    fn andamento(g: &Gravacao) -> String {
        let s = g.situacao();
        if s.caminho.is_none() {
            return "Conectando…".into();
        }
        let ate = g.ate.map(|a| format!("até {}", sistema::hora(a)));
        [
            Some(if s.espera {
                "Sem sinal, tentando de novo".to_string()
            } else {
                duracao(s.dura / SEGUNDO)
            }),
            Some(tamanho(s.bytes)),
            ate,
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
    }

    /// Terceira aba de Ao vivo.
    pub(super) fn pagina_de_gravacoes(&self, filtros: View, e: &Enviar) -> View {
        let c = cores(self.esquema);
        let grupo = |t: &str| {
            texto(t, SUBTITULO)
                .font_weight(FontWeight::SEMI_BOLD)
                .margin(Thickness::new(0.0, 12.0, 0.0, 4.0))
                .automation_heading_level(AutomationHeadingLevel::Level2)
        };
        let item = |sinal: View, nome: &str, detalhe: String, botoes: Vec<KeyedView>| {
            cartao().padding(Thickness::xy(16.0, 12.0)).content(
                Grid::new()
                    .column_spacing(16.0)
                    .columns([GridLength::Pixel(20.0), GridLength::STAR, GridLength::Auto])
                    .children((
                        sinal,
                        StackPanel::new()
                            .grid_column(1)
                            .spacing(2.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .children((linha(nome, CORPO), linha(detalhe, LEGENDA).foreground(c.fraco))),
                        StackPanel::new()
                            .grid_column(2)
                            .orientation(Orientation::Horizontal)
                            .spacing(4.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .keyed_children(botoes),
                    )),
            )
        };
        let mut v: Vec<KeyedView> = Vec::new();
        if !self.gravacoes.is_empty() {
            v.push(keyed("agora", grupo("Gravando agora")));
        }
        for (id, g) in &self.gravacoes {
            let nome = if g.programa.is_empty() {
                g.canal.clone()
            } else {
                format!("{} em {}", g.programa, g.canal)
            };
            let parar = Button::new()
                .automation_name(format!("Parar a gravação de {nome}"))
                .on_click(ao(e, Acao::PararGravacao(*id)))
                .content("Parar");
            v.push(keyed(
                format!("g{id}"),
                item(
                    ponto(c.vivo).horizontal_alignment(HorizontalAlignment::Center).into(),
                    &nome,
                    Self::andamento(g),
                    vec![keyed("parar", parar)],
                ),
            ));
        }
        if !self.dados.seguidas.is_empty() {
            v.push(keyed("series", grupo("Séries")));
        }
        for s in &self.dados.seguidas {
            let detalhe = match self.por_vir(&s.canal, &s.nome).0 {
                0 => format!("Todos os episódios em {} · nenhum novo no guia", s.canal),
                1 => format!("Todos os episódios em {} · 1 no guia", s.canal),
                n => format!("Todos os episódios em {} · {n} no guia", s.canal),
            };
            let tirar = botao_icone(
                glifo::FECHAR,
                &format!("Parar de gravar a série {}", s.nome),
                ao(e, Acao::Seguir(s.canal.clone(), s.nome.clone(), false)),
            );
            v.push(keyed(
                format!("s{}{}", s.canal, s.nome),
                item(
                    icone(glifo::SERIES, 16.0).into(),
                    &s.nome,
                    detalhe,
                    vec![keyed("tirar", tirar)],
                ),
            ));
        }
        if !self.dados.marcados.is_empty() {
            v.push(keyed("marcados", grupo("Marcados")));
        }
        for m in &self.dados.marcados {
            let detalhe = format!(
                "{} em {} · {}",
                quando(m.inicio),
                m.canal,
                if m.gravar { "vai gravar" } else { "aviso" }
            );
            let tirar = botao_icone(
                glifo::FECHAR,
                &format!("Desmarcar {}", m.nome),
                ao(e, Acao::Desmarcar(m.canal.clone(), m.inicio)),
            );
            v.push(keyed(
                format!("m{}{}", m.canal, m.inicio),
                item(
                    icone(sinal(m), 16.0).into(),
                    &m.nome,
                    detalhe,
                    vec![keyed("tirar", tirar)],
                ),
            ));
        }
        if !self.gravados.is_empty() {
            v.push(keyed(
                "prontas",
                Grid::new().children((
                    grupo("Gravações prontas"),
                    Button::new()
                        .horizontal_alignment(HorizontalAlignment::Right)
                        .vertical_alignment(VerticalAlignment::Center)
                        .on_click(ao(e, Acao::PastaDeGravacoes))
                        .content("Abrir a pasta"),
                )),
            ));
        }
        for g in &self.gravados {
            let assistir = botao_icone(
                glifo::TOCAR,
                &format!("Assistir {}", g.nome),
                ao(e, Acao::AbrirGravado(g.caminho.clone())),
            );
            v.push(keyed(
                format!("a{}", g.nome),
                item(
                    icone(glifo::FILMES, 16.0).into(),
                    &g.nome,
                    format!("{} · {}", quando(g.quando), tamanho(g.bytes)),
                    vec![keyed("tocar", assistir)],
                ),
            ));
        }
        let corpo: View = if v.is_empty() {
            recado(
                "Nada gravado ainda",
                "Grave pelo botão no player ou clique em um programa do guia para marcar. O SharkTV precisa estar aberto ou perto do relógio na hora.",
                &c,
            )
        } else {
            rolagem(
                StackPanel::new()
                    .spacing(4.0)
                    .margin(Thickness::new(MARGEM, 0.0, MARGEM, 24.0))
                    .keyed_children(v),
            )
            .into()
        };
        pagina("Ao vivo", Some(filtros), corpo)
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn nomes_de_arquivo() {
        assert_eq!(nome_de_arquivo("A/B: \"C\"?  D."), "A B C D");
        assert_eq!(nome_de_arquivo(&"á".repeat(300)).chars().count(), 120);
        assert_eq!((tamanho(5 << 20), tamanho(3 << 29)), ("5 MB".into(), "1,5 GB".into()));
    }

    #[test]
    fn opcoes_conforme_a_marca() {
        let m = Marcado {
            canal: "A".into(),
            nome: "X".into(),
            inicio: 1,
            fim: 2,
            gravar: false,
            serie: vec![],
        };
        let nomes = |x: Option<&Marcado>| opcoes(&m, x, None).into_iter().map(|o| o.0).collect::<Vec<_>>();
        assert_eq!(nomes(None), ["Avisar quando começar", "Gravar de A"]);
        assert_eq!(nomes(Some(&m)), ["Gravar de A", "Tirar o aviso"]);
        let da_serie = Marcado {
            gravar: true,
            serie: vec![1],
            ..m.clone()
        };
        let v = opcoes(&m, Some(&da_serie), Some(true));
        assert_eq!(v[1].0, "Não gravar este episódio");
        assert_eq!(v[2].0, "Parar de gravar a série");
    }
}
