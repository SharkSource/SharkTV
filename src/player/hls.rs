//! HLS: playlists, segmentos TS e fMP4, AES-128 e áudio separado.

use super::legenda::{self, Fala};
use super::mp4::Fragmentos;
use super::ts::Ts;
use super::{Continuo, Demux, Pacote, SEGUNDO, Tempo, Trilha, es};
use crate::formato::{Fonte, qualidade};
use crate::rede::{self, falha};
#[cfg(test)]
use aes::cipher::block_padding::NoPadding;
use aes::cipher::{BlockDecryptMut, KeyIvInit};
use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

type Decifrador = cbc::Decryptor<aes::Aes128>;

#[derive(Debug, Default, PartialEq)]
struct Lista {
    variantes: Vec<Variante>,
    audios: Vec<Audio>,
    legendas: Vec<Audio>,
    segmentos: Vec<Segmento>,
    alvo: f64,
    fim: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Variante {
    url: String,
    banda: u64,
    altura: u32,
    audio: String,
    legendas: String,
    /// Som em Dolby: a mesma imagem com som comum gasta menos.
    dolby: bool,
}

/// Som ou legenda em playlist própria.
#[derive(Clone, Debug, PartialEq)]
struct Audio {
    grupo: String,
    nome: String,
    padrao: bool,
    url: Option<String>,
}

/// Cabeçalho dos fragmentos: endereço e trecho.
type Mapa = Arc<(String, Option<(u64, u64)>)>;

#[derive(Clone, Debug, PartialEq)]
struct Segmento {
    numero: u64,
    url: String,
    duracao: f64,
    faixa: Option<(u64, u64)>,
    chave: Option<Arc<Chave>>,
    mapa: Option<Mapa>,
    descontinuo: bool,
}

#[derive(Debug, PartialEq)]
struct Chave {
    url: String,
    iv: Option<[u8; 16]>,
}

fn atributos(t: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut resto = t;
    std::iter::from_fn(move || {
        let (nome, r) = resto.split_once('=')?;
        let (valor, r) = if let Some(r) = r.strip_prefix('"') {
            let (v, r) = r.split_once('"').unwrap_or((r, ""));
            (v, r.trim_start_matches(','))
        } else {
            r.split_once(',').unwrap_or((r, ""))
        };
        resto = r;
        Some((nome.trim(), valor))
    })
}

fn faixa(t: &str, anterior: u64) -> Option<(u64, u64)> {
    let (n, inicio) = t.split_once('@').map_or((t, None), |(n, i)| (n, i.parse().ok()));
    let inicio = inicio.unwrap_or(anterior);
    let n = n.trim().parse::<u64>().ok().filter(|n| *n > 0)?;
    Some((inicio, inicio.checked_add(n)?))
}

/// Segundos de uma playlist; `inf` e negativos, que também são números, não valem.
fn segundos(t: &str) -> Option<f64> {
    t.trim().parse().ok().filter(|s| (0.0..=86_400.0).contains(s))
}

fn ler_lista(texto: &str, base: &str) -> io::Result<Lista> {
    let mut l = Lista::default();
    let mut numero = 0;
    let mut duracao = None;
    let mut variante: Option<Variante> = None;
    let (mut chave, mut mapa, mut trecho) = (None, None, None);
    let mut fim_trecho = 0;
    let mut descontinuo = false;
    for linha in texto.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let Some(marca) = linha.strip_prefix('#') else {
            let url = rede::juntar(base, linha);
            if let Some(v) = variante.take() {
                l.variantes.push(Variante { url, ..v });
            } else if let Some(duracao) = duracao.take() {
                l.segmentos.push(Segmento {
                    numero,
                    url,
                    duracao,
                    faixa: trecho.take(),
                    chave: chave.clone(),
                    mapa: mapa.clone(),
                    descontinuo: std::mem::take(&mut descontinuo),
                });
                numero += 1;
            }
            continue;
        };
        let (nome, valor) = marca.split_once(':').unwrap_or((marca, ""));
        match nome {
            "EXTINF" => duracao = Some(valor.split(',').next().and_then(segundos).unwrap_or(0.0)),
            "EXT-X-TARGETDURATION" => l.alvo = segundos(valor).unwrap_or(6.0),
            "EXT-X-MEDIA-SEQUENCE" => {
                numero = valor.trim().parse().ok().filter(|n| *n < u64::MAX / 2).unwrap_or(0);
            }
            "EXT-X-DISCONTINUITY" => descontinuo = true,
            "EXT-X-ENDLIST" => l.fim = true,
            "EXT-X-BYTERANGE" => {
                trecho = faixa(valor, fim_trecho);
                fim_trecho = trecho.map_or(0, |t: (u64, u64)| t.1);
            }
            "EXT-X-KEY" => {
                let (mut metodo, mut url, mut iv) = ("", None, None);
                for (n, v) in atributos(valor) {
                    match n {
                        "METHOD" => metodo = v,
                        "URI" => url = Some(rede::juntar(base, v)),
                        "IV" => {
                            iv = u128::from_str_radix(v.trim_start_matches("0x").trim_start_matches("0X"), 16)
                                .ok()
                                .map(u128::to_be_bytes);
                        }
                        _ => {}
                    }
                }
                chave = match (metodo, url) {
                    ("NONE", _) => None,
                    ("AES-128", Some(url)) => Some(Arc::new(Chave { url, iv })),
                    _ => return Err(falha("este canal usa uma proteção que o app não abre")),
                };
            }
            "EXT-X-MAP" => {
                let mut url = String::new();
                let mut f = None;
                for (n, v) in atributos(valor) {
                    match n {
                        "URI" => url = rede::juntar(base, v),
                        "BYTERANGE" => f = faixa(v, 0),
                        _ => {}
                    }
                }
                mapa = Some(Arc::new((url, f)));
            }
            "EXT-X-MEDIA" => {
                let mut a = Audio {
                    grupo: String::new(),
                    nome: String::new(),
                    padrao: false,
                    url: None,
                };
                let mut tipo = "";
                for (n, v) in atributos(valor) {
                    match n {
                        "TYPE" => tipo = v,
                        "GROUP-ID" => a.grupo = v.into(),
                        "NAME" => a.nome = v.into(),
                        "DEFAULT" => a.padrao = v == "YES",
                        "URI" => a.url = Some(rede::juntar(base, v)),
                        _ => {}
                    }
                }
                match tipo {
                    "AUDIO" => l.audios.push(a),
                    "SUBTITLES" => l.legendas.push(a),
                    _ => {}
                }
            }
            "EXT-X-STREAM-INF" => {
                let mut v = Variante::default();
                for (n, x) in atributos(valor) {
                    match n {
                        "BANDWIDTH" => v.banda = x.parse().unwrap_or(0),
                        "RESOLUTION" => {
                            v.altura = x
                                .split_once(['x', 'X'])
                                .and_then(|(l, a)| Some(qualidade(l.trim().parse().ok()?, a.trim().parse().ok()?)))
                                .unwrap_or(0);
                        }
                        "AUDIO" => v.audio = x.into(),
                        "SUBTITLES" => v.legendas = x.into(),
                        "CODECS" => v.dolby = x.contains("ac-3") || x.contains("ec-3"),
                        _ => {}
                    }
                }
                variante = Some(v);
            }
            _ => {}
        }
    }
    Ok(l)
}

/// Uma playlist de segmentos em andamento.
struct Corrente {
    fonte: Fonte,
    segmentos: VecDeque<Segmento>,
    /// Número do próximo segmento que ainda não entrou na fila.
    seguinte: u64,
    alvo: f64,
    fim: bool,
    lida: Instant,
    /// Última vez que apareceu um segmento novo.
    novidade: Instant,
    falhas: u32,
    aberto: Option<Aberto>,
    ts: Ts,
    fragmentos: Fragmentos,
    mapa: Option<Mapa>,
    chave: Option<(String, [u8; 16])>,
    /// Pedaço de som sem contêiner, à espera do fim.
    solto: Vec<u8>,
    solto_fim: Tempo,
    trilha_solta: Option<Arc<Trilha>>,
    saida: VecDeque<Pacote>,
    ultimo: Tempo,
    /// Início de cada segmento, só para vídeos com fim.
    todos: Vec<(f64, Segmento)>,
    /// Deslocamento do id da trilha, para o áudio separado não repetir o do vídeo.
    desloca_id: u32,
    /// O som deste vídeo vem de outra playlist.
    som_a_parte: bool,
    /// Bits por segundo do último segmento baixado, até alguém olhar.
    medida: Option<u64>,
}

struct Aberto {
    corpo: Box<dyn Read + Send>,
    url: String,
    /// Posição do primeiro byte do segmento e a do último, quando ele é um trecho de arquivo.
    faixa: (u64, Option<u64>),
    tamanho: Option<u64>,
    lidos: u64,
    /// Tempo à espera da rede, sem as pausas de fila cheia.
    lendo: Duration,
    duracao: f64,
    cifra: Option<Decifrador>,
    pendente: Vec<u8>,
    fragmentado: bool,
    /// Som sem contêiner; decidido pelos primeiros bytes.
    solto: Option<bool>,
}

const BLOCO: usize = 64 * 1024;
/// O que se guarda de um pedaço que só pode ser lido inteiro.
const MAIOR_PEDACO: usize = 512 * 1024 * 1024;
/// Pausas, em ms, entre as tentativas de retomar um segmento que caiu.
const ESPERAS: [u64; 7] = [0, 300, 700, 1500, 2500, 3000, 3000];
/// Ao vivo, insistir demais deixa o canal para trás.
const TENTATIVAS_AO_VIVO: usize = 4;

impl Corrente {
    fn nova(fonte: Fonte, lista: Lista, desloca_id: u32) -> io::Result<Self> {
        if lista.segmentos.is_empty() {
            return Err(falha("o canal está sem transmissão"));
        }
        let mut c = Self {
            fonte,
            segmentos: VecDeque::new(),
            seguinte: 0,
            alvo: lista.alvo.max(1.0),
            fim: lista.fim,
            lida: Instant::now(),
            novidade: Instant::now(),
            falhas: 0,
            aberto: None,
            ts: Ts::default(),
            fragmentos: Fragmentos::default(),
            mapa: None,
            chave: None,
            solto: Vec::new(),
            solto_fim: 0,
            trilha_solta: None,
            saida: VecDeque::new(),
            ultimo: 0,
            todos: Vec::new(),
            desloca_id,
            som_a_parte: false,
            medida: None,
        };
        if lista.fim {
            let mut t = 0.0;
            for s in &lista.segmentos {
                c.todos.push((t, s.clone()));
                t += s.duracao;
            }
        }
        // Ao vivo começa três segmentos antes do fim, como manda o HLS.
        let pular = if lista.fim {
            0
        } else {
            lista.segmentos.len().saturating_sub(3)
        };
        c.receber_lista(lista, pular);
        Ok(c)
    }

    fn receber_lista(&mut self, l: Lista, pular: usize) {
        self.fim = l.fim;
        self.alvo = l.alvo.max(1.0);
        // A numeração voltou ao começo: o servidor reiniciou a transmissão.
        if l.segmentos.last().is_some_and(|s| s.numero + 50 < self.seguinte) {
            self.seguinte = 0;
        }
        for s in l.segmentos.into_iter().skip(pular) {
            if s.numero >= self.seguinte {
                self.seguinte = s.numero + 1;
                self.novidade = Instant::now();
                self.segmentos.push_back(s);
            }
        }
    }

    fn com_url(&self, url: &str) -> Fonte {
        Fonte {
            url: url.to_string(),
            ..self.fonte.clone()
        }
    }

    fn baixar(&self, url: &str, faixa: Option<(u64, u64)>) -> io::Result<Vec<u8>> {
        let mut v = Vec::new();
        rede::abrir(&self.com_url(url), faixa.map(|(a, b)| (a, Some(b - 1))))?
            .corpo
            .take(256 * 1024 * 1024)
            .read_to_end(&mut v)?;
        Ok(v)
    }

    /// Lê mais um pedaço. `false` quando o vídeo acabou.
    fn avancar(&mut self, tempo: &mut Continuo) -> io::Result<bool> {
        if self.aberto.is_none() {
            let Some(s) = self.segmentos.pop_front() else {
                if self.fim {
                    return Ok(false);
                }
                self.atualizar()?;
                return Ok(true);
            };
            let comeco = Instant::now();
            if let Err(e) = self.insistir(|c| c.abrir_segmento(&s)) {
                return self.pular(e);
            }
            if s.descontinuo {
                let separado = self.desloca_id > 0;
                tempo.descontinuidade(!separado, separado || !self.som_a_parte);
            }
            if let Some(a) = &mut self.aberto {
                a.lendo = comeco.elapsed();
            }
        }
        let a = self.aberto.as_mut().unwrap();
        let antes = a.pendente.len();
        a.pendente.resize(antes + BLOCO, 0);
        let comeco = Instant::now();
        let lido = a.corpo.read(&mut a.pendente[antes..]);
        a.lendo += comeco.elapsed();
        let n = match lido {
            Ok(n) => n,
            Err(_) => {
                a.pendente.truncate(antes);
                // Se a queda demorar, a volta já começa na qualidade que esta rede aguentava.
                if let Some(v) = a.velocidade() {
                    VELOCIDADE.store(v, Relaxed);
                }
                return match self.insistir(Self::retomar) {
                    Ok(()) => Ok(true),
                    Err(e) => {
                        self.aberto = None;
                        self.pular(e)
                    }
                };
            }
        };
        a.pendente.truncate(antes + n);
        a.lidos += n as u64;
        if a.pendente.len().max(self.solto.len()) > MAIOR_PEDACO {
            self.aberto = None;
            self.solto.clear();
            return Err(falha("pedaço de vídeo grande demais"));
        }
        let acabou = n == 0;
        if a.fragmentado && !acabou {
            return Ok(true);
        }
        let mut claro = if let Some(cifra) = &mut a.cifra {
            // O último bloco fica retido: é nele que está o preenchimento.
            let mut prontos = a.pendente.len() / 16 * 16;
            if !acabou && prontos == a.pendente.len() {
                prontos = prontos.saturating_sub(16);
            }
            let mut c: Vec<u8> = a.pendente.drain(..prontos).collect();
            for bloco in c.chunks_exact_mut(16) {
                cifra.decrypt_block_mut(bloco.into());
            }
            if acabou
                && let Some(&p) = c.last()
                && (1..=16).contains(&p)
                && c.len() >= usize::from(p)
            {
                c.truncate(c.len() - usize::from(p));
            }
            c
        } else {
            std::mem::take(&mut a.pendente)
        };
        if a.fragmentado {
            for mut p in self.fragmentos.segmento(&claro) {
                p.pts = tempo.ajustar(p.pts, false, p.trilha.codec.eh_video());
                self.saida.push_back(p);
            }
        } else if !claro.is_empty()
            && *a.solto.get_or_insert_with(|| {
                claro.starts_with(b"ID3") || matches!(claro[..], [0xFF, b, ..] if b & 0xE0 == 0xE0)
            })
            || a.solto == Some(true)
        {
            self.solto.append(&mut claro);
            if acabou {
                let (inicio, quadros) = es::segmento(&std::mem::take(&mut self.solto));
                let inicio = inicio.unwrap_or(self.solto_fim);
                for mut p in quadros {
                    self.solto_fim = inicio + p.pts;
                    p.pts = tempo.ajustar(inicio + p.pts, true, false);
                    self.trilha_solta = Some(Arc::clone(&p.trilha));
                    self.saida.push_back(p);
                }
            }
        } else {
            self.ts.receber(&claro, tempo);
            if acabou {
                self.ts.terminar(tempo);
            }
            self.saida.append(&mut self.ts.saida);
            // Reaproveita a memória do pedaço.
            claro.clear();
            if self.aberto.as_ref().is_some_and(|a| a.pendente.is_empty()) {
                self.aberto.as_mut().unwrap().pendente = claro;
            }
        }
        if acabou && let Some(a) = self.aberto.take() {
            self.falhas = 0;
            self.medida = a.velocidade();
        }
        Ok(true)
    }

    /// Repete o que falhou por causa da rede; recusas do servidor não mudam com o tempo.
    fn insistir(&mut self, mut f: impl FnMut(&mut Self) -> io::Result<()>) -> io::Result<()> {
        let quantas = if self.fim { ESPERAS.len() } else { TENTATIVAS_AO_VIVO };
        let mut r = Ok(());
        for (i, ms) in ESPERAS.into_iter().take(quantas).enumerate() {
            std::thread::sleep(Duration::from_millis(ms));
            r = f(self);
            match &r {
                Err(e) if rede::passageiro(e) || i == 0 => {}
                _ => break,
            }
        }
        r
    }

    /// Reabre o segmento no byte em que a conexão caiu.
    fn retomar(&mut self) -> io::Result<()> {
        let Some(a) = &self.aberto else { return Ok(()) };
        let de = a.faixa.0 + a.lidos;
        let nova = rede::abrir(&self.com_url(&a.url), Some((de, a.faixa.1)))?;
        let mut corpo = nova.corpo;
        // Servidor que ignora o trecho manda tudo de novo: o que já veio é descartado.
        if !nova.parcial && io::copy(&mut (&mut corpo).take(de), &mut io::sink())? != de {
            return Err(falha("a conexão caiu"));
        }
        self.aberto.as_mut().unwrap().corpo = corpo;
        Ok(())
    }

    /// Passa para a mesma transmissão em outra qualidade, no próximo segmento.
    fn trocar_lista(&mut self, fonte: Fonte, l: Lista) -> bool {
        if l.fim != self.fim || l.segmentos.is_empty() {
            return false;
        }
        self.aberto = None;
        self.ts.limpar();
        self.solto.clear();
        self.fonte = fonte;
        self.alvo = l.alvo.max(1.0);
        self.lida = Instant::now();
        if self.fim {
            let feitos = self.todos.len() - self.segmentos.len();
            let agora = self.todos.get(feitos).map_or(f64::MAX, |s| s.0);
            let mut t = 0.0;
            let novos: Vec<(f64, Segmento)> = l
                .segmentos
                .into_iter()
                .map(|s| {
                    let inicio = t;
                    t += s.duracao;
                    (inicio, s)
                })
                .collect();
            let i = if novos.len() == self.todos.len() {
                feitos
            } else {
                novos.partition_point(|s| s.0 + 0.1 < agora)
            };
            self.segmentos = novos[i..].iter().map(|s| s.1.clone()).collect();
            self.todos = novos;
            return true;
        }
        let proximo = self.segmentos.front().map_or(self.seguinte, |s| s.numero);
        let (primeiro, ultimo) = (l.segmentos[0].numero, l.segmentos[l.segmentos.len() - 1].numero);
        // Quando as qualidades não numeram igual, recomeça perto do ao vivo.
        let pular = if (primeiro..=ultimo + 1).contains(&proximo) {
            self.seguinte = proximo;
            0
        } else {
            self.seguinte = 0;
            l.segmentos.len().saturating_sub(3)
        };
        self.segmentos.clear();
        self.receber_lista(l, pular);
        true
    }

    /// Ao vivo, um segmento com defeito é pulado; três seguidos são erro.
    fn pular(&mut self, e: io::Error) -> io::Result<bool> {
        self.falhas += 1;
        if self.fim || self.falhas >= 3 {
            return Err(e);
        }
        self.ts.limpar();
        Ok(true)
    }

    fn abrir_segmento(&mut self, s: &Segmento) -> io::Result<()> {
        if let Some(m) = s.mapa.as_ref().filter(|m| self.mapa.as_ref() != Some(m)) {
            let b = self.baixar(&m.0, m.1)?;
            self.fragmentos.abertura(&b);
            self.mapa.clone_from(&s.mapa);
        }
        let cifra = match &s.chave {
            None => None,
            Some(k) => {
                if self.chave.as_ref().is_none_or(|c| c.0 != k.url) {
                    let v = self.baixar(&k.url, None)?;
                    let v = v.try_into().map_err(|_| falha("chave do canal inválida"))?;
                    self.chave = Some((k.url.clone(), v));
                }
                let iv = k.iv.unwrap_or_else(|| u128::from(s.numero).to_be_bytes());
                Some(Decifrador::new(&self.chave.as_ref().unwrap().1.into(), &iv.into()))
            }
        };
        let aberta = rede::abrir(&self.com_url(&s.url), s.faixa.map(|(a, b)| (a, Some(b - 1))))?;
        self.aberto = Some(Aberto {
            corpo: aberta.corpo,
            url: s.url.clone(),
            faixa: (s.faixa.map_or(0, |f| f.0), s.faixa.map(|f| f.1 - 1)),
            tamanho: s.faixa.map(|(a, b)| b - a).or(aberta.tamanho),
            lidos: 0,
            lendo: Duration::ZERO,
            duracao: s.duracao,
            cifra,
            pendente: Vec::new(),
            fragmentado: s.mapa.is_some(),
            solto: None,
        });
        Ok(())
    }

    /// Relê a playlist ao vivo, esperando o tempo mínimo entre leituras.
    fn atualizar(&mut self) -> io::Result<()> {
        let espera = Duration::from_secs_f64((self.alvo / 2.0).clamp(1.0, 5.0));
        std::thread::sleep(espera.saturating_sub(self.lida.elapsed()));
        self.lida = Instant::now();
        let l = match baixar_lista(&self.fonte) {
            Ok(l) => l,
            // Uma leitura perdida não derruba o canal: tenta de novo na próxima.
            Err(e) if rede::passageiro(&e) && !self.parou() => return Ok(()),
            Err(e) => return Err(e),
        };
        // Ficou para trás (computador suspenso): recomeça perto do ao vivo.
        let longe = l.segmentos.first().is_some_and(|s| s.numero > self.seguinte);
        let pular = if longe { l.segmentos.len().saturating_sub(3) } else { 0 };
        self.receber_lista(l, pular);
        if self.parou() {
            return Err(falha("o canal parou de transmitir"));
        }
        Ok(())
    }

    /// Tempo demais sem segmento novo.
    fn parou(&self) -> bool {
        self.novidade.elapsed().as_secs_f64() > self.alvo * 4.0 + 15.0
    }

    fn trilhas(&self) -> Vec<Arc<Trilha>> {
        let mut t = self.ts.trilhas();
        t.extend(self.fragmentos.trilhas());
        t.extend(self.trilha_solta.clone());
        t
    }

    fn buscar(&mut self, alvo: f64) -> f64 {
        let i = self.todos.partition_point(|s| s.0 <= alvo).saturating_sub(1);
        self.segmentos = self.todos[i..].iter().map(|s| s.1.clone()).collect();
        self.aberto = None;
        self.saida.clear();
        self.solto.clear();
        self.ts.limpar();
        self.todos[i].0
    }
}

impl Aberto {
    /// Bits por segundo; pouco dado diz mais sobre a espera do que sobre a rede.
    fn velocidade(&self) -> Option<u64> {
        let t = self.lendo.as_secs_f64();
        (self.lidos > 32 * 1024 && t > 0.0).then(|| (self.lidos as f64 * 8.0 / t) as u64)
    }

    /// Neste passo o segmento demora bem mais para chegar do que para tocar.
    fn atrasado(&self) -> bool {
        let t = self.lendo.as_secs_f64();
        let Some(total) = self.tamanho.filter(|_| t > 2.5 && self.lidos > 0) else {
            return false;
        };
        t * total as f64 / self.lidos as f64 > self.duracao * 1.3
    }
}

fn baixar_lista(fonte: &Fonte) -> io::Result<Lista> {
    let mut texto = Vec::new();
    let a = rede::abrir(fonte, None)?;
    a.corpo.take(32 * 1024 * 1024).read_to_end(&mut texto)?;
    ler_lista(&String::from_utf8_lossy(&texto), &a.url)
}

/// Escolhe a qualidade pela velocidade medida.
struct Qualidade {
    /// Da mais leve para a mais pesada, todas com o mesmo grupo de som.
    opcoes: Vec<Variante>,
    atual: usize,
    velocidade: Option<u64>,
    trocou: Instant,
    /// Espera até tentar subir; dobra a cada descida, para não ficar indo e voltando.
    paciencia: Duration,
}

/// Velocidade da última transmissão, para a próxima já começar na qualidade certa.
static VELOCIDADE: AtomicU64 = AtomicU64::new(0);
/// Parte da velocidade que a qualidade pode ocupar.
const FOLGA: f64 = 0.75;
/// Quanto de vídeo pronto dispensa trocar no meio do segmento.
const FOLGADO: Tempo = 4 * SEGUNDO;

impl Qualidade {
    fn nova(mut opcoes: Vec<Variante>, velocidade: u64) -> Self {
        opcoes.sort_by_key(|v| (v.banda, v.altura));
        let mut q = Self {
            atual: opcoes.len() - 1,
            opcoes,
            velocidade: None,
            trocou: Instant::now(),
            paciencia: Duration::from_secs(20),
        };
        if velocidade > 0 {
            q.atual = q.cabe(velocidade);
        }
        q
    }

    /// A mais pesada que cabe nesta velocidade.
    fn cabe(&self, velocidade: u64) -> usize {
        let teto = (velocidade as f64 * FOLGA) as u64;
        self.opcoes.partition_point(|v| v.banda <= teto).saturating_sub(1)
    }

    fn medir(&mut self, amostra: u64) {
        // Uma piora vale na hora; uma melhora, aos poucos.
        let v = match self.velocidade {
            Some(v) if amostra > v => v + (amostra - v) / 3,
            _ => amostra,
        };
        self.velocidade = Some(v);
        VELOCIDADE.store(v, Relaxed);
    }

    /// Qualidade para o próximo segmento, se for outra.
    fn proxima(&self, folga: Tempo) -> Option<usize> {
        let i = self.cabe(self.velocidade?);
        let atual = self.opcoes[self.atual].banda as f64;
        if i < self.atual {
            // Com vídeo de sobra, só desce se a rede não acompanha mesmo.
            (folga < FOLGADO || self.velocidade? as f64 <= atual * 1.05).then_some(i)
        } else {
            (i > self.atual && folga >= FOLGADO && self.trocou.elapsed() > self.paciencia).then_some(self.atual + 1)
        }
    }

    fn mudar(&mut self, i: usize) {
        if i < self.atual {
            self.paciencia = (self.paciencia * 2).min(Duration::from_secs(320));
        }
        self.atual = i;
        self.trocou = Instant::now();
    }
}

pub struct Hls {
    video: Corrente,
    qualidade: Option<Qualidade>,
    /// Vídeo já baixado e ainda não mostrado.
    folga: Tempo,
    /// Trocou no meio de um segmento: a leitura recomeça do ponto que está na tela.
    reler: bool,
    audio: Option<Corrente>,
    opcoes: Vec<Audio>,
    escolhida: usize,
    tempo: Continuo,
    duracao: Option<Tempo>,
    base: Fonte,
    textos: Textos,
}

/// Legendas em WebVTT, só em vídeos com fim.
#[derive(Default)]
struct Textos {
    opcoes: Vec<Audio>,
    pedacos: Vec<(f64, Segmento)>,
    proximo: usize,
    falas: Vec<Fala>,
}

/// Quanto a legenda é lida à frente do vídeo.
const ADIANTE: f64 = 20.0;

/// As línguas em lista separada recebem números a partir daqui.
pub(super) const ID_AUDIO: u32 = 0x1_0000;

impl Hls {
    pub fn abrir(fonte: &Fonte, texto: &str, url: &str, altura_maxima: u32) -> io::Result<Self> {
        let base = Fonte {
            url: url.to_string(),
            ..fonte.clone()
        };
        let mestre = ler_lista(texto, url)?;
        if mestre.variantes.is_empty() {
            let video = Corrente::nova(base.clone(), mestre, 0)?;
            return Ok(Self::montar(video, None, Vec::new(), 0, base));
        }
        let melhor = mestre
            .variantes
            .iter()
            .filter(|v| v.altura <= altura_maxima)
            .max_by_key(|v| (v.altura, !v.dolby, v.banda))
            .or_else(|| mestre.variantes.iter().min_by_key(|v| (v.altura, v.banda)))
            .unwrap();
        let qualidade = Qualidade::nova(
            mestre
                .variantes
                .iter()
                .filter(|v| {
                    // Sem altura, é a faixa só de som.
                    (v.altura > 0 || melhor.altura == 0)
                        && v.altura <= melhor.altura
                        && v.banda <= melhor.banda
                        && (&v.audio, v.dolby) == (&melhor.audio, melhor.dolby)
                })
                .cloned()
                .collect(),
            VELOCIDADE.load(Relaxed),
        );
        let v = qualidade.opcoes[qualidade.atual].clone();
        let opcoes: Vec<Audio> = mestre
            .audios
            .iter()
            .filter(|a| a.grupo == v.audio && a.url.is_some())
            .cloned()
            .collect();
        let escolhida = opcoes.iter().position(|a| a.padrao).unwrap_or(0);
        let legendas = mestre
            .legendas
            .iter()
            .filter(|a| a.grupo == v.legendas && a.url.is_some())
            .cloned();
        let legendas: Vec<Audio> = legendas.collect();
        let video = Self::corrente(&base, &v.url, 0)?;
        let audio = match opcoes.get(escolhida) {
            Some(a) => Some(Self::corrente(
                &base,
                a.url.as_ref().unwrap(),
                ID_AUDIO + escolhida as u32,
            )?),
            None => None,
        };
        let mut h = Self::montar(video, audio, opcoes, escolhida, base);
        h.qualidade = (qualidade.opcoes.len() > 1).then_some(qualidade);
        if !h.video.todos.is_empty() {
            h.textos.opcoes = legendas;
        }
        Ok(h)
    }

    /// Muda de qualidade quando a rede pede. Se não conseguir, segue na atual.
    fn acertar_qualidade(&mut self) {
        let Some(q) = &mut self.qualidade else { return };
        let mut no_meio = false;
        if let Some(m) = self.video.medida.take() {
            q.medir(m);
        } else if let Some(a) = &self.video.aberto
            && q.atual > 0
            && self.folga < FOLGADO
            && a.atrasado()
            && let Some(m) = a.velocidade()
        {
            q.medir(m);
            no_meio = true;
        } else {
            return;
        }
        let Some(i) = q.proxima(self.folga) else { return };
        let fonte = Fonte {
            url: q.opcoes[i].url.clone(),
            ..self.base.clone()
        };
        let Ok(l) = baixar_lista(&fonte) else { return };
        if self.video.trocar_lista(fonte, l) {
            q.mudar(i);
            self.reler = no_meio && self.video.fim;
        }
    }

    /// Baixa o próximo pedaço da legenda quando o vídeo chega perto dele.
    fn ler_legenda(&mut self) {
        let agora = self.video.ultimo as f64 / SEGUNDO as f64;
        while let Some((inicio, s)) = self.textos.pedacos.get(self.textos.proximo)
            && *inicio < agora + ADIANTE
        {
            // Sem um pedaço, o vídeo segue e a legenda volta no próximo.
            if let Ok(b) = self.video.baixar(&s.url, s.faixa) {
                let t = |s: f64| (s * SEGUNDO as f64) as Tempo;
                self.textos
                    .falas
                    .extend(legenda::do_vtt(&String::from_utf8_lossy(&b), t(*inicio), t(s.duracao)));
            }
            self.textos.proximo += 1;
        }
    }

    fn reposicionar_legenda(&mut self, t: f64) {
        self.textos.falas.clear();
        self.textos.proximo = self.textos.pedacos.partition_point(|p| p.0 <= t).saturating_sub(1);
    }

    fn corrente(base: &Fonte, url: &str, id: u32) -> io::Result<Corrente> {
        let fonte = Fonte {
            url: url.to_string(),
            ..base.clone()
        };
        let l = baixar_lista(&fonte)?;
        Corrente::nova(fonte, l, id)
    }

    fn montar(mut video: Corrente, audio: Option<Corrente>, opcoes: Vec<Audio>, escolhida: usize, base: Fonte) -> Self {
        video.som_a_parte = audio.is_some();
        let duracao = video
            .todos
            .last()
            .map(|(t, s)| ((t + s.duracao) * SEGUNDO as f64) as Tempo);
        Self {
            video,
            qualidade: None,
            folga: 0,
            reler: false,
            audio,
            opcoes,
            escolhida,
            tempo: Continuo::default(),
            duracao,
            base,
            textos: Textos::default(),
        }
    }
}

impl Demux for Hls {
    fn trilhas(&self) -> Vec<Arc<Trilha>> {
        let mut t = self.video.trilhas();
        let Some(audio) = &self.audio else { return t };
        t.retain(|t| t.codec.eh_video());
        let modelo = audio.trilhas().into_iter().find(|t| !t.codec.eh_video());
        if let Some(modelo) = modelo {
            t.extend(self.opcoes.iter().enumerate().map(|(i, o)| {
                Arc::new(Trilha {
                    id: ID_AUDIO + i as u32,
                    nome: o.nome.clone(),
                    ..(*modelo).clone()
                })
            }));
        }
        t
    }

    fn proximo(&mut self) -> io::Result<Option<Pacote>> {
        self.ler_legenda();
        let mut video_acabou = false;
        loop {
            // Lê primeiro a corrente que está atrás, para as duas filas andarem juntas.
            let do_audio = self
                .audio
                .as_ref()
                .is_some_and(|a| video_acabou || a.ultimo < self.video.ultimo);
            let c = if do_audio {
                self.audio.as_mut().unwrap()
            } else {
                &mut self.video
            };
            if let Some(mut p) = c.saida.pop_front() {
                c.ultimo = p.pts;
                if do_audio == p.trilha.codec.eh_video() && self.audio.is_some() {
                    continue;
                }
                if do_audio {
                    let c = self.audio.as_mut().unwrap();
                    if p.trilha.id != c.desloca_id {
                        p.trilha = Arc::new(Trilha {
                            id: c.desloca_id,
                            ..(*p.trilha).clone()
                        });
                    }
                }
                return Ok(Some(p));
            }
            let avancou = c.avancar(&mut self.tempo)?;
            if !do_audio {
                self.acertar_qualidade();
                if self.reler {
                    return Ok(None);
                }
            }
            if !avancou {
                if do_audio || self.audio.is_none() {
                    return Ok(None);
                }
                video_acabou = true;
            }
        }
    }

    fn buscar(&mut self, t: Tempo) -> io::Result<bool> {
        if self.video.todos.is_empty() {
            return Ok(false);
        }
        let alvo = t as f64 / SEGUNDO as f64;
        let inicio = self.video.buscar(alvo);
        self.video.ultimo = (inicio * SEGUNDO as f64) as Tempo;
        let mut som = self.video.ultimo;
        if let Some(a) = &mut self.audio {
            // A folga evita baixar um pedaço que acaba logo onde o vídeo começa.
            som = (a.buscar((inicio + 0.25).min(alvo.max(inicio))) * SEGUNDO as f64) as Tempo;
            a.ultimo = som;
        }
        self.tempo.reiniciar(self.video.ultimo, som);
        self.reposicionar_legenda(inicio);
        Ok(true)
    }

    fn duracao(&self) -> Option<Tempo> {
        self.duracao
    }

    fn folga(&mut self, t: Tempo) {
        self.folga = t;
    }

    fn reler(&mut self) -> bool {
        std::mem::take(&mut self.reler)
    }

    fn escolher_audio(&mut self, id: u32) {
        let Some(i) = id.checked_sub(ID_AUDIO).map(|i| i as usize) else {
            self.video.ts.escolher_audio(id);
            return;
        };
        if i == self.escolhida {
            return;
        }
        let Some(url) = self.opcoes.get(i).and_then(|o| o.url.as_ref()) else {
            return;
        };
        if let Ok(mut c) = Self::corrente(&self.base, url, id) {
            if !c.todos.is_empty() {
                c.buscar(self.video.ultimo as f64 / SEGUNDO as f64);
            }
            c.ultimo = self.video.ultimo;
            self.audio = Some(c);
            self.escolhida = i;
        }
    }

    fn legendas(&self) -> Vec<(u32, String)> {
        self.textos
            .opcoes
            .iter()
            .enumerate()
            .map(|(i, o)| (i as u32, o.nome.clone()))
            .collect()
    }

    fn escolher_legenda(&mut self, id: Option<u32>) -> bool {
        self.textos.pedacos.clear();
        self.textos.falas.clear();
        let url = id
            .and_then(|i| self.textos.opcoes.get(i as usize))
            .and_then(|o| o.url.as_ref());
        if let Some(url) = url
            && let Ok(c) = Self::corrente(&self.base, url, 0)
        {
            self.textos.pedacos = c.todos;
        }
        id.is_some()
    }

    fn falas(&mut self) -> Vec<Fala> {
        std::mem::take(&mut self.textos.falas)
    }
}

/// Lê uma playlist qualquer, só para ver se ela não derruba nada.
#[cfg(test)]
pub(super) fn conferir(texto: &str) {
    _ = ler_lista(texto, "https://h/a/l.m3u8");
}

/// Decifra tudo de uma vez; só para conferir a versão por pedaços nos testes.
#[cfg(test)]
fn decifrar(b: &mut [u8], k: [u8; 16], iv: [u8; 16]) -> &[u8] {
    Decifrador::new(&k.into(), &iv.into())
        .decrypt_padded_mut::<NoPadding>(b)
        .unwrap()
}

#[cfg(test)]
mod testes {
    use super::*;

    fn qualidades(velocidade: u64) -> Qualidade {
        let v = |banda, altura| Variante {
            banda,
            altura,
            ..Default::default()
        };
        Qualidade::nova(vec![v(6_000_000, 1080), v(400_000, 240), v(2_000_000, 720)], velocidade)
    }

    #[test]
    fn qualidade_segue_a_rede() {
        // Sem medida, começa na melhor; com medida, na que cabe.
        assert_eq!(qualidades(0).atual, 2);
        assert_eq!(qualidades(3_000_000).atual, 1);
        assert_eq!(qualidades(100_000).atual, 0);

        let mut q = qualidades(0);
        assert_eq!(q.proxima(0), None);
        q.velocidade = Some(3_000_000);
        assert_eq!(q.proxima(0), Some(1));
        // Com vídeo de sobra, uma folga pequena não derruba a qualidade.
        q.velocidade = Some(7_000_000);
        assert_eq!(q.proxima(10 * SEGUNDO), None);
        assert_eq!(q.proxima(0), Some(1));

        // Subir pede folga e paciência, um degrau de cada vez.
        q.mudar(0);
        q.velocidade = Some(50_000_000);
        assert_eq!(q.proxima(10 * SEGUNDO), None);
        q.paciencia = Duration::ZERO;
        assert_eq!(q.proxima(10 * SEGUNDO), Some(1));
        assert_eq!(q.proxima(SEGUNDO), None);
    }

    #[test]
    fn playlists() {
        let m = ler_lista(
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Português, BR\",DEFAULT=YES,URI=\"a/p.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=100,RESOLUTION=1280x720,CODECS=\"avc1,mp4a\",AUDIO=\"a\"\nv/720.m3u8\n",
            "https://h/x/m.m3u8",
        )
        .unwrap();
        assert_eq!(m.audios[0].nome, "Português, BR");
        assert_eq!(m.variantes[0].url, "https://h/x/v/720.m3u8");
        assert_eq!((m.variantes[0].altura, m.variantes[0].audio.as_str()), (720, "a"));
        for (medida, linhas) in [
            ("1920x1088", 1080),
            ("3840x1600", 2160),
            ("1080x1920", 1080),
            ("7680x4320", 4320),
        ] {
            let t = format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,RESOLUTION={medida}\nv.m3u8\n");
            assert_eq!(ler_lista(&t, "https://h/m.m3u8").unwrap().variantes[0].altura, linhas);
        }
        let l = ler_lista(
            "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\",IV=0x01\n#EXTINF:5.5,\n#EXT-X-BYTERANGE:100@0\ns.ts\n#EXT-X-DISCONTINUITY\n#EXTINF:6,\n#EXT-X-BYTERANGE:50\ns.ts\n#EXT-X-ENDLIST",
            "https://h/l.m3u8",
        )
        .unwrap();
        assert!(l.fim);
        assert_eq!(l.segmentos[1].numero, 8);
        assert_eq!(l.segmentos[1].faixa, Some((100, 150)));
        assert!(l.segmentos[1].descontinuo);
        assert_eq!(l.segmentos[0].chave.as_ref().unwrap().iv.unwrap()[15], 1);
        assert!(ler_lista("#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"k\"", "h").is_err());
        // Números absurdos não valem.
        let l = ler_lista(
            "#EXT-X-TARGETDURATION:inf\n#EXT-X-MEDIA-SEQUENCE:18446744073709551615\n#EXTINF:nan,\n#EXT-X-BYTERANGE:0@0\na.ts\n#EXTINF:-3,\n#EXT-X-BYTERANGE:18446744073709551615@9\nb.ts",
            "https://h/l.m3u8",
        )
        .unwrap();
        assert_eq!((l.alvo, l.segmentos[0].numero), (6.0, 0));
        assert!(l.segmentos.iter().all(|s| s.duracao == 0.0 && s.faixa.is_none()));
    }

    #[test]
    fn cifra_bloco_a_bloco() {
        let original: Vec<u8> = (0..64).collect();
        let (mut a, mut b) = (original.clone(), original);
        let mut c = Decifrador::new(&[3; 16].into(), &[9; 16].into());
        for bloco in a.chunks_exact_mut(16) {
            c.decrypt_block_mut(bloco.into());
        }
        assert_eq!(a, decifrar(&mut b, [3; 16], [9; 16]));
    }
}
