//! Som de Blu-ray, decodificado em Rust: DTS e TrueHD.

use super::decod::Som;
use super::{Pacote, SEGUNDO, Tempo};
use oxideav_dts::{CoreStreamDecoder, parse_frame_header};
use std::panic::{AssertUnwindSafe, catch_unwind};
use truehd::process::stream::{StreamDecoder, StreamError, StreamFrame};
use truehd::structs::channel::ChannelLabel;

/// Caixas na ordem do Windows.
const FRENTE_E: usize = 0;
const FRENTE_D: usize = 1;
const CENTRO: usize = 2;
const GRAVE: usize = 3;
const TRAS_E: usize = 4;
const TRAS_D: usize = 5;
const LADO_E: usize = 6;
const LADO_D: usize = 7;

/// Volume de um canal repartido entre duas caixas.
const METADE: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Para onde vai um canal do filme.
type Destino = &'static [(usize, f32)];

/// Canais da saída: mono, estéreo, 5.1 ou 7.1, os arranjos comuns no Windows.
fn arranjo(destinos: &[Destino]) -> usize {
    let usadas = || destinos.iter().flat_map(|d| d.iter().map(|x| x.0));
    if usadas().all(|c| c == CENTRO) {
        1
    } else {
        match usadas().max().unwrap_or(0) {
            0 | 1 => 2,
            2..=5 => 6,
            _ => 8,
        }
    }
}

/// Acrescenta `n` instantes a `dados`, com `valor(canal, instante)` de -1 a 1.
fn montar(dados: &mut Vec<f32>, destinos: &[Destino], canais: usize, n: usize, valor: impl Fn(usize, usize) -> f32) {
    let inicio = dados.len();
    dados.resize(inicio + n * canais, 0.0);
    for (i, saida) in dados[inicio..].chunks_exact_mut(canais).enumerate() {
        for (c, destino) in destinos.iter().enumerate() {
            let v = valor(c, i);
            for &(caixa, volume) in *destino {
                saida[if canais == 1 { 0 } else { caixa }] += v * volume;
            }
        }
        for v in saida {
            *v = v.clamp(-1.0, 1.0);
        }
    }
}

/// DTS. O DTS-HD traz um DTS comum junto, e é ele que toca.
#[derive(Default)]
pub struct Dts {
    interno: Option<CoreStreamDecoder>,
}

/// Caixas de cada arranjo do DTS, na ordem em que os canais vêm.
fn caixas_dts(arranjo: u8) -> Option<&'static [Destino]> {
    const E: Destino = &[(FRENTE_E, 1.0)];
    const D: Destino = &[(FRENTE_D, 1.0)];
    const C: Destino = &[(CENTRO, 1.0)];
    const TE: Destino = &[(TRAS_E, 1.0)];
    const TD: Destino = &[(TRAS_D, 1.0)];
    const T: Destino = &[(TRAS_E, METADE), (TRAS_D, METADE)];
    const CE: Destino = &[(CENTRO, METADE), (FRENTE_E, METADE)];
    const CD: Destino = &[(CENTRO, METADE), (FRENTE_D, METADE)];
    Some(match arranjo {
        0 => &[C],
        1..=4 => &[E, D],
        5 => &[C, E, D],
        6 => &[E, D, T],
        7 => &[C, E, D, T],
        8 => &[E, D, TE, TD],
        9 => &[C, E, D, TE, TD],
        10 => &[CE, CD, E, D, TE, TD],
        _ => return None,
    })
}

impl Dts {
    pub fn limpar(&mut self) {
        self.interno = None;
    }

    /// Acrescenta a `som` o que sair deste pacote. Um quadro estragado é pulado.
    pub fn decodificar(&mut self, p: &Pacote, som: &mut Som) {
        // O decodificador é de terceiros e lê dados da rede: uma falha nele não derruba o vídeo.
        if !matches!(
            catch_unwind(AssertUnwindSafe(|| self.passar(&p.dados, som))),
            Ok(Some(()))
        ) {
            self.limpar();
        }
    }

    fn passar(&mut self, mut b: &[u8], som: &mut Som) -> Option<()> {
        // Pode vir mais de um quadro; depois do DTS comum, a parte HD é ignorada.
        while b.starts_with(&[0x7F, 0xFE, 0x80, 0x01]) {
            let c = parse_frame_header(b).ok()?;
            let (quadro, resto) = b.split_at_checked(usize::from(c.frame_size_bytes))?;
            b = resto;
            let caixas = caixas_dts(c.amode)?;
            let taxa = c.sample_rate_hz()?;
            let canais = caixas.len();
            let d = match &mut self.interno {
                Some(d) if d.channel_count() == canais => d,
                d => d.insert(CoreStreamDecoder::new(canais)),
            };
            let mut planos = d.decode_frame(quadro, &c).ok()?;
            let mut destinos = caixas.to_vec();
            let grave = d.take_last_lfe_pcm();
            if !grave.is_empty() {
                planos.push(grave);
                destinos.push(&[(GRAVE, 1.0)]);
            }
            let n = planos.iter().map(Vec::len).min()?;
            let canais = arranjo(&destinos);
            if som.dados.is_empty() {
                (som.canais, som.taxa) = (canais as u32, taxa);
            } else if (som.canais, som.taxa) != (canais as u32, taxa) {
                break;
            }
            montar(&mut som.dados, &destinos, canais, n, |c, i| {
                planos[c][i] as f32 / 2_147_483_648.0
            });
        }
        Some(())
    }
}

/// TrueHD; o Atmos toca pelo 7.1 que vem dentro dele.
pub struct TrueHd {
    interno: StreamDecoder,
    /// Os quadros têm menos de 1 ms: saem em grupos.
    juntos: Som,
}

/// Quanto juntar antes de entregar.
const GRUPO: Tempo = SEGUNDO / 100;

/// Os canais até 7.1 ficam na terceira versão do som; se ela não existir, vale a maior antes dela.
const ATE_71: usize = 2;

fn novo_truehd() -> Option<StreamDecoder> {
    StreamDecoder::for_presentation(ATE_71).ok()
}

/// `par` diz se há caixas laterais e traseiras ao mesmo tempo.
fn caixa_truehd(c: ChannelLabel, par: bool) -> Destino {
    use ChannelLabel::*;
    match c {
        L => &[(FRENTE_E, 1.0)],
        R => &[(FRENTE_D, 1.0)],
        C => &[(CENTRO, 1.0)],
        LFE | LFE2 => &[(GRAVE, 1.0)],
        Ls | Lsd if par => &[(LADO_E, 1.0)],
        Rs | Rsd if par => &[(LADO_D, 1.0)],
        Ls | Lsd | Lb => &[(TRAS_E, 1.0)],
        Rs | Rsd | Rb => &[(TRAS_D, 1.0)],
        Cb => &[(TRAS_E, METADE), (TRAS_D, METADE)],
        Lsc | Lw | Tfl => &[(FRENTE_E, METADE)],
        Rsc | Rw | Tfr => &[(FRENTE_D, METADE)],
        Tsl | Tbl => &[(TRAS_E, METADE)],
        Tsr | Tbr => &[(TRAS_D, METADE)],
        Tc | Tfc => &[(FRENTE_E, 0.5), (FRENTE_D, 0.5)],
    }
}

impl TrueHd {
    pub fn novo() -> Option<Self> {
        Some(Self {
            interno: novo_truehd()?,
            juntos: Som::default(),
        })
    }

    pub fn limpar(&mut self) {
        self.interno.reset();
        self.juntos.dados.clear();
    }

    /// Acrescenta a `som` o que já estiver junto. Depois de um erro, espera o próximo começo.
    pub fn decodificar(&mut self, p: &Pacote, som: &mut Som) {
        let r = catch_unwind(AssertUnwindSafe(|| self.passar(p, som)));
        match r {
            Ok(Ok(())) => {}
            Ok(Err(_)) => self.interno.reset(),
            Err(_) => {
                self.juntos.dados.clear();
                if let Some(d) = novo_truehd() {
                    self.interno = d;
                }
            }
        }
    }

    fn passar(&mut self, p: &Pacote, som: &mut Som) -> Result<(), StreamError> {
        let Self { interno, juntos } = self;
        interno.push_bytes_with(&p.dados, |f| {
            juntar(juntos, &f, p.pts, som);
            Ok(())
        })
    }
}

fn juntar(juntos: &mut Som, f: &StreamFrame, pts: Tempo, som: &mut Som) {
    let Some(a) = f.presentations.iter().last().map(|x| x.decoded) else {
        return;
    };
    let nomes = &a.channel_labels;
    if a.is_duplicate || nomes.is_empty() || nomes.len() > 16 || a.sampling_frequency == 0 {
        return;
    }
    let tem = |v: &[ChannelLabel]| nomes.iter().any(|c| v.contains(c));
    let par = tem(&[ChannelLabel::Ls, ChannelLabel::Lsd]) && tem(&[ChannelLabel::Lb, ChannelLabel::Cb]);
    let destinos: Vec<Destino> = nomes.iter().map(|c| caixa_truehd(*c, par)).collect();
    let canais = arranjo(&destinos);
    let formato = (canais as u32, a.sampling_frequency);
    if !juntos.dados.is_empty() && (juntos.canais, juntos.taxa) != formato {
        juntos.dados.clear();
    }
    if juntos.dados.is_empty() {
        (juntos.canais, juntos.taxa) = formato;
        juntos.pts = pts;
    }
    let n = a.sample_length.min(a.pcm_data.len());
    montar(&mut juntos.dados, &destinos, canais, n, |c, i| {
        a.pcm_data[i][c] as f32 / 8_388_608.0
    });
    let minimo = (GRUPO * Tempo::from(juntos.taxa) / SEGUNDO) as usize * canais;
    if juntos.dados.len() >= minimo && som.dados.is_empty() {
        som.dados.append(&mut juntos.dados);
        (som.canais, som.taxa, som.pts) = (juntos.canais, juntos.taxa, juntos.pts);
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::player::{Codec, Trilha};
    use oxideav_dts::{CoreEncoder, EncoderConfig};
    use std::sync::Arc;
    use truehd::process::EXAMPLE_DATA;

    fn pacote(codec: Codec, dados: Vec<u8>) -> Pacote {
        Pacote {
            trilha: Arc::new(Trilha::nova(1, codec)),
            pts: 0,
            chave: true,
            dados,
        }
    }

    /// Um tom por canal, na ordem do DTS, comprimido pelo codificador em Rust.
    fn dts(tons: &[f64], grave: bool) -> Vec<Vec<u8>> {
        let principais = tons.len() - usize::from(grave);
        let config = EncoderConfig::new(48_000, principais)
            .and_then(|c| c.with_lfe(grave).with_bit_rate(1_509_000))
            .unwrap();
        let mut e = CoreEncoder::new(config).unwrap();
        let onda = |hz: &f64| -> Vec<f64> {
            (0..12_000)
                .map(|i| 0.25 * (std::f64::consts::TAU * hz * f64::from(i) / 48_000.0).sin())
                .collect()
        };
        let planos: Vec<Vec<f64>> = tons.iter().map(onda).collect();
        let mut v = e.push(&planos.iter().map(Vec::as_slice).collect::<Vec<_>>()).unwrap();
        v.extend(e.flush());
        v
    }

    /// Pico e frequência de uma caixa, longe do começo e do fim.
    fn medir(dados: &[f32], canais: usize, caixa: usize) -> (f32, f32) {
        let v: Vec<f32> = dados.iter().skip(caixa).step_by(canais).copied().collect();
        let meio = &v[2400..v.len() - 2400];
        let voltas = meio.windows(2).filter(|j| j[0] < 0.0 && j[1] >= 0.0).count();
        (
            meio.iter().fold(0f32, |m, v| m.max(v.abs())),
            voltas as f32 * 48_000.0 / meio.len() as f32,
        )
    }

    #[test]
    fn dts_toca_cada_canal_na_sua_caixa() {
        // O DTS começa pelo centro; o Windows, pela frente esquerda.
        let casos: [(&[f64], bool, &[f32]); 3] = [
            (
                &[700.0, 300.0, 500.0, 1100.0, 1300.0, 60.0],
                true,
                &[300.0, 500.0, 700.0, 60.0, 1100.0, 1300.0],
            ),
            (&[300.0, 500.0], false, &[300.0, 500.0]),
            (&[700.0], false, &[700.0]),
        ];
        for (tons, grave, esperado) in casos {
            let mut d = Dts::default();
            let mut som = Som::default();
            let mut tudo = Vec::new();
            for mut q in dts(tons, grave) {
                // A parte HD, que vem depois, não atrapalha.
                q.extend([0x64, 0x58, 0x20, 0x25, 0, 1, 2, 3]);
                som.dados.clear();
                d.decodificar(&pacote(Codec::Dts, q), &mut som);
                assert_eq!((som.canais as usize, som.taxa), (esperado.len(), 48_000));
                tudo.append(&mut som.dados);
            }
            for (caixa, hz) in esperado.iter().enumerate() {
                let (pico, ouvido) = medir(&tudo, esperado.len(), caixa);
                assert!((0.22..0.28).contains(&pico), "caixa {caixa}: pico {pico}");
                assert!((ouvido - hz).abs() < 15.0, "caixa {caixa}: {ouvido} Hz, esperado {hz}");
            }
        }
    }

    #[test]
    fn truehd_junta_os_quadros() {
        let mut d = TrueHd::novo().unwrap();
        let mut som = Som::default();
        let mut instantes = 0;
        for i in 0..60 {
            som.dados.clear();
            let p = Pacote {
                pts: i * SEGUNDO / 600,
                ..pacote(Codec::TrueHd, EXAMPLE_DATA.to_vec())
            };
            // O mesmo trecho em seguida seria descartado, por ser repetido.
            d.interno.reset();
            d.decodificar(&p, &mut som);
            if !som.dados.is_empty() {
                assert_eq!((som.canais, som.taxa), (2, 48_000));
                assert!(som.dados.len() >= 960);
                assert_eq!(som.pts, instantes * SEGUNDO / 48_000);
                instantes += som.dados.len() as i64 / 2;
            }
        }
        assert_eq!(instantes, 4800);
    }

    #[test]
    fn arranjos_do_windows() {
        use ChannelLabel::*;
        let casos: [(&[ChannelLabel], usize, &[usize]); 4] = [
            (&[C], 1, &[2]),
            (&[L, R], 2, &[0, 1]),
            (&[L, R, C, LFE, Ls, Rs], 6, &[0, 1, 2, 3, 4, 5]),
            (&[L, R, C, LFE, Ls, Rs, Lb, Rb], 8, &[0, 1, 2, 3, 6, 7, 4, 5]),
        ];
        for (nomes, canais, caixas) in casos {
            let v: Vec<Destino> = nomes.iter().map(|c| caixa_truehd(*c, nomes.contains(&Lb))).collect();
            assert_eq!(arranjo(&v), canais);
            assert!(v.iter().zip(caixas).all(|(d, c)| d[0].0 == *c));
        }
    }

    #[test]
    fn dados_estragados_nao_derrubam() {
        let mut semente = 7u32;
        let mut sorte = || {
            semente = semente.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (semente >> 8) as usize
        };
        let quadros = dts(&[700.0, 300.0, 500.0, 1100.0, 1300.0, 60.0], true);
        let (mut a, mut b) = (Dts::default(), TrueHd::novo().unwrap());
        let mut som = Som::default();
        for i in 0..400 {
            for (codec, bom) in [
                (Codec::Dts, quadros[i % quadros.len()].as_slice()),
                (Codec::TrueHd, EXAMPLE_DATA),
            ] {
                let mut dados = bom.to_vec();
                for _ in 0..1 + sorte() % 6 {
                    let onde = sorte() % dados.len();
                    dados[onde] = sorte() as u8;
                }
                dados.truncate(dados.len() - sorte() % 3 * 20);
                som.dados.clear();
                match codec {
                    Codec::Dts => a.decodificar(&pacote(codec, dados), &mut som),
                    _ => b.decodificar(&pacote(codec, dados), &mut som),
                }
                assert!(som.dados.iter().all(|v| v.abs() <= 1.0));
            }
        }
        // Com dados bons, o som volta.
        let mut volta = |usar: &mut dyn FnMut(&mut Som)| {
            som.dados.clear();
            usar(&mut som);
            som.dados.len()
        };
        assert!(volta(&mut |s| a.decodificar(&pacote(Codec::Dts, quadros[3].clone()), s)) > 0);
        assert!((0..30).any(|_| volta(&mut |s| b.decodificar(&pacote(Codec::TrueHd, EXAMPLE_DATA.to_vec()), s)) > 0));
    }
}
