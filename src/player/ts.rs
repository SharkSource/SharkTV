//! Leitor de MPEG-TS: recebe pedaços de bytes e devolve quadros.

use super::{Codec, Continuo, Pacote, Tempo, Trilha, quadros};
use std::collections::VecDeque;
use std::sync::Arc;

const PACOTE: usize = 188;
/// Um quadro de vídeo maior que isto é lixo de transmissão com defeito.
const MAXIMO_PES: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub struct Ts {
    resto: Vec<u8>,
    pmt: Option<u16>,
    fluxos: Vec<Fluxo>,
    audio: Option<u32>,
    pub saida: VecDeque<Pacote>,
}

struct Fluxo {
    pid: u16,
    codec: Codec,
    nome: String,
    trilha: Option<Arc<Trilha>>,
    pes: Vec<u8>,
    /// Pedaço de quadro de áudio que continua no próximo PES.
    sobra: Vec<u8>,
    proximo: Tempo,
}

impl Ts {
    pub fn trilhas(&self) -> Vec<Arc<Trilha>> {
        self.fluxos
            .iter()
            .map(|f| f.trilha.clone().unwrap_or_else(|| Arc::new(f.vazia())))
            .collect()
    }

    pub fn escolher_audio(&mut self, id: u32) {
        self.audio = Some(id);
    }

    /// Esquece quadros pela metade, como antes de avançar o vídeo.
    pub fn limpar(&mut self) {
        self.resto.clear();
        self.saida.clear();
        for f in &mut self.fluxos {
            f.pes.clear();
            f.sobra.clear();
        }
    }

    pub fn receber(&mut self, mut b: &[u8], tempo: &mut Continuo) {
        let mut resto = std::mem::take(&mut self.resto);
        while !resto.is_empty() && !b.is_empty() {
            let falta = PACOTE.saturating_sub(resto.len()).min(b.len());
            resto.extend(&b[..falta]);
            b = &b[falta..];
            if resto.len() < PACOTE {
                break;
            }
            if resto[0] == 0x47 {
                self.pacote(&resto, tempo);
                resto.clear();
            } else {
                let p = resto.iter().position(|&x| x == 0x47).unwrap_or(resto.len());
                resto.drain(..p);
            }
        }
        while b.len() >= PACOTE {
            if b[0] == 0x47 && (b.len() == PACOTE || b[PACOTE] == 0x47) {
                self.pacote(&b[..PACOTE], tempo);
                b = &b[PACOTE..];
            } else {
                b = &b[1..];
            }
        }
        resto.extend(b);
        self.resto = resto;
    }

    /// Entrega o último quadro de cada fluxo.
    pub fn terminar(&mut self, tempo: &mut Continuo) {
        for i in 0..self.fluxos.len() {
            self.fechar(i, tempo);
        }
    }

    fn pacote(&mut self, p: &[u8], tempo: &mut Continuo) {
        let pid = u16::from(p[1] & 0x1F) << 8 | u16::from(p[2]);
        let comeca = p[1] & 0x40 != 0;
        let erro = p[1] & 0x80 != 0;
        let inicio = match p[3] >> 4 & 3 {
            1 => 4,
            3 => 5 + usize::from(p[4]),
            _ => return,
        };
        if erro || inicio >= PACOTE {
            return;
        }
        let dados = &p[inicio..];
        if pid == 0 && comeca {
            self.pat(dados);
        } else if Some(pid) == self.pmt && comeca {
            self.ler_pmt(dados);
        } else if let Some(i) = self.fluxos.iter().position(|f| f.pid == pid) {
            let f = &self.fluxos[i];
            if !f.codec.eh_video() && self.audio.is_some_and(|a| a != u32::from(pid)) {
                return;
            }
            if comeca {
                self.fechar(i, tempo);
            }
            let f = &mut self.fluxos[i];
            if (comeca || !f.pes.is_empty()) && f.pes.len() < MAXIMO_PES {
                f.pes.extend(dados);
                // O áudio traz o tamanho: não precisa esperar o PES seguinte.
                if f.pes.len() > 6 {
                    let n = usize::from(u16::from_be_bytes([f.pes[4], f.pes[5]]));
                    if n > 0 && f.pes.len() >= n + 6 {
                        f.pes.truncate(n + 6);
                        self.fechar(i, tempo);
                    }
                }
            }
        }
    }

    fn pat(&mut self, d: &[u8]) {
        let Some(s) = secao(d) else { return };
        let achado = s.chunks_exact(4).find_map(|c| {
            (u16::from_be_bytes([c[0], c[1]]) != 0).then(|| u16::from(c[2] & 0x1F) << 8 | u16::from(c[3]))
        });
        if achado.is_some() {
            self.pmt = achado;
        }
    }

    fn ler_pmt(&mut self, d: &[u8]) {
        let Some(s) = secao(d).filter(|s| s.len() > 4) else {
            return;
        };
        let mut p = 4 + (usize::from(s[2] & 15) << 8 | usize::from(s[3]));
        let mut novos = Vec::new();
        while p + 5 <= s.len() {
            let pid = u16::from(s[p + 1] & 0x1F) << 8 | u16::from(s[p + 2]);
            let n = usize::from(s[p + 3] & 15) << 8 | usize::from(s[p + 4]);
            let descritores = s.get(p + 5..p + 5 + n).unwrap_or(&[]);
            let mut codec = match s[p] {
                0x01 | 0x02 => Some(Codec::Mpeg2),
                0x03 | 0x04 => Some(Codec::Mp3),
                0x0F => Some(Codec::Aac),
                0x1B => Some(Codec::H264),
                0x24 => Some(Codec::Hevc),
                0x81 => Some(Codec::Ac3),
                0x87 => Some(Codec::Eac3),
                _ => None,
            };
            let mut nome = String::new();
            let mut q = descritores;
            while q.len() >= 2 {
                let fim = (2 + usize::from(q[1])).min(q.len());
                match q[0] {
                    0x0A if fim >= 5 => nome = idioma(&q[2..5]),
                    0x6A if s[p] == 6 => codec = Some(Codec::Ac3),
                    0x7A if s[p] == 6 => codec = Some(Codec::Eac3),
                    _ => {}
                }
                q = &q[fim..];
            }
            if let Some(codec) = codec {
                novos.push((pid, codec, nome));
            }
            p += 5 + n;
        }
        // Um vídeo só: canais com câmeras extras não devem misturar quadros.
        let mut tem_video = false;
        novos.retain(|n| !n.1.eh_video() || !std::mem::replace(&mut tem_video, true));
        let iguais = self.fluxos.len() == novos.len()
            && self
                .fluxos
                .iter()
                .zip(&novos)
                .all(|(f, n)| (f.pid, f.codec) == (n.0, n.1));
        if !iguais {
            if !novos.iter().any(|n| Some(u32::from(n.0)) == self.audio) {
                self.audio = None;
            }
            self.fluxos = novos
                .into_iter()
                .map(|(pid, codec, nome)| Fluxo {
                    pid,
                    codec,
                    nome,
                    trilha: None,
                    pes: Vec::new(),
                    sobra: Vec::new(),
                    proximo: 0,
                })
                .collect();
        }
    }

    fn fechar(&mut self, i: usize, tempo: &mut Continuo) {
        let f = &mut self.fluxos[i];
        let mut pes = std::mem::take(&mut f.pes);
        if pes.len() < 9 || pes[..3] != [0, 0, 1] {
            return;
        }
        let inicio = 9 + usize::from(pes[8]);
        let pts = (pes[7] & 0x80 != 0 && pes.len() >= 14).then(|| {
            let b = |i: usize| i64::from(pes[i]);
            let v = (b(9) >> 1 & 7) << 30 | b(10) << 22 | (b(11) >> 1) << 15 | b(12) << 7 | b(13) >> 1;
            v * 1000 / 9
        });
        if inicio >= pes.len() {
            return;
        }
        let pts = pts.map(|p| tempo.ajustar(p, true, f.codec.eh_video()));
        if f.codec.eh_video() {
            let Some(pts) = pts else { return };
            pes.drain(..inicio);
            let trilha = f.trilha.get_or_insert_with(|| {
                Arc::new(Trilha {
                    nome: f.nome.clone(),
                    ..Trilha::nova(u32::from(f.pid), f.codec)
                })
            });
            self.saida.push_back(Pacote {
                trilha: Arc::clone(trilha),
                pts,
                chave: quadros::eh_chave(f.codec, &pes),
                dados: pes,
            });
            return;
        }
        // A marca de tempo vale para o primeiro quadro que começa neste PES.
        let antes = f.sobra.len();
        f.sobra.extend(&pes[inicio..]);
        if antes == 0
            && let Some(p) = pts
        {
            f.proximo = p;
        }
        let mut novo_tempo = pts.filter(|_| antes > 0);
        let dados = std::mem::take(&mut f.sobra);
        let mut p = 0;
        while p < dados.len() {
            let Some(q) = quadros::ler(f.codec, &dados[p..]) else {
                if dados.len() - p < 9 {
                    break;
                }
                p += 1;
                continue;
            };
            if p + q.tamanho > dados.len() {
                break;
            }
            if q.amostras == 0 {
                p += q.tamanho;
                continue;
            }
            if p >= antes
                && let Some(t) = novo_tempo.take()
            {
                f.proximo = t;
            }
            let nova = f
                .trilha
                .as_ref()
                .is_none_or(|t| (t.taxa, t.canais) != (q.taxa, q.canais));
            if nova {
                f.trilha = Some(Arc::new(Trilha {
                    config: if f.codec == Codec::Aac {
                        q.config.to_vec()
                    } else {
                        Vec::new()
                    },
                    taxa: q.taxa,
                    canais: q.canais,
                    ..f.vazia()
                }));
            }
            self.saida.push_back(Pacote {
                trilha: Arc::clone(f.trilha.as_ref().unwrap()),
                pts: f.proximo,
                chave: true,
                dados: dados[p + q.cabecalho..p + q.tamanho].to_vec(),
            });
            f.proximo += i64::from(q.amostras) * super::SEGUNDO / i64::from(q.taxa);
            p += q.tamanho;
        }
        f.sobra = dados[p.min(dados.len())..].to_vec();
    }
}

impl Fluxo {
    fn vazia(&self) -> Trilha {
        Trilha {
            nome: self.nome.clone(),
            ..Trilha::nova(u32::from(self.pid), self.codec)
        }
    }
}

/// Conteúdo de uma seção PSI, sem o cabeçalho de 8 bytes nem o CRC.
fn secao(d: &[u8]) -> Option<&[u8]> {
    let d = d.get(1 + usize::from(*d.first()?)..)?;
    let n = usize::from(*d.get(1)? & 15) << 8 | usize::from(*d.get(2)?);
    // Tabelas que não cabem em um pacote são raras em canais; usa-se o que veio.
    d.get(8..(3 + n).saturating_sub(4).min(d.len()))
}

pub fn idioma(codigo: &[u8]) -> String {
    match codigo {
        b"por" | b"pob" | b"pt" | b"pt-BR" => "Português".into(),
        b"eng" | b"en" => "Inglês".into(),
        b"spa" | b"es" => "Espanhol".into(),
        b"jpn" | b"ja" => "Japonês".into(),
        b"kor" | b"ko" => "Coreano".into(),
        b"fre" | b"fra" | b"fr" => "Francês".into(),
        b"ita" | b"it" => "Italiano".into(),
        b"ger" | b"deu" | b"de" => "Alemão".into(),
        b"hun" | b"hu" => "Húngaro".into(),
        b"rus" | b"ru" => "Russo".into(),
        b"chi" | b"zho" | b"zh" => "Chinês".into(),
        b"ara" | b"ar" => "Árabe".into(),
        b"tur" | b"tr" => "Turco".into(),
        b"pol" | b"pl" => "Polonês".into(),
        b"dut" | b"nld" | b"nl" => "Holandês".into(),
        b"swe" | b"sv" => "Sueco".into(),
        b"nor" | b"nob" | b"no" => "Norueguês".into(),
        b"dan" | b"da" => "Dinamarquês".into(),
        b"fin" | b"fi" => "Finlandês".into(),
        b"hin" | b"hi" => "Híndi".into(),
        b"heb" | b"he" => "Hebraico".into(),
        b"gre" | b"ell" | b"el" => "Grego".into(),
        b"cze" | b"ces" | b"cs" => "Tcheco".into(),
        b"rum" | b"ron" | b"ro" => "Romeno".into(),
        b"ukr" | b"uk" => "Ucraniano".into(),
        b"tha" | b"th" => "Tailandês".into(),
        b"vie" | b"vi" => "Vietnamita".into(),
        b"ind" | b"id" => "Indonésio".into(),
        b"und" | b"" => String::new(),
        c => String::from_utf8_lossy(c).into_owned(),
    }
}
