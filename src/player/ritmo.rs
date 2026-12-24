//! Muda a velocidade do som sem mudar o tom da voz: emenda trechos curtos nos pontos em que as
//! ondas mais se parecem (WSOLA).

use super::decod::Som;
use super::{SEGUNDO, Tempo};

#[derive(Default)]
pub struct Ritmo {
    entrada: Vec<f32>,
    /// Tempo do vídeo no começo de `entrada`.
    pts: Tempo,
    /// Fim do último trecho, que se mistura ao começo do próximo.
    cauda: Vec<f32>,
    formato: (u32, u32),
}

impl Ritmo {
    pub fn limpar(&mut self) {
        self.entrada.clear();
        self.cauda.clear();
    }

    /// Troca o som pelo mesmo trecho na velocidade `v`. Pode voltar vazio, à espera de mais som.
    pub fn passar(&mut self, som: &mut Som, v: f64) {
        if self.formato != (som.taxa, som.canais) {
            self.limpar();
            self.formato = (som.taxa, som.canais);
        }
        let canais = som.canais as usize;
        let tempo = |quadros: usize| quadros as Tempo * SEGUNDO / Tempo::from(som.taxa);
        // Buraco na transmissão: recomeça dali.
        let esperado = self.pts + tempo(self.entrada.len() / canais);
        if (self.entrada.is_empty() && self.cauda.is_empty()) || (som.pts - esperado).abs() > SEGUNDO / 10 {
            self.limpar();
            self.pts = som.pts;
        }
        self.entrada.append(&mut som.dados);
        som.pts = self.pts;

        let ms = |m: f64| (m * f64::from(som.taxa) / 1000.0) as usize;
        let trecho = ms((125.0 - 50.0 * (v - 0.5)).clamp(50.0, 125.0));
        let (emenda, procura) = (ms(8.0), ms(20.0));
        let passo = trecho - emenda;
        let anda = (passo as f64 * v).round() as usize;
        let precisa = (procura + trecho).max(anda);
        let mut usado = 0;
        while self.entrada.len() / canais - usado >= precisa {
            let e = &self.entrada[usado * canais..];
            if self.cauda.is_empty() {
                som.dados.extend(&e[..passo * canais]);
                self.cauda.extend(&e[passo * canais..trecho * canais]);
            } else {
                let i = melhor(&self.cauda, e, canais, emenda, procura) * canais;
                let e = &e[i..];
                for q in 0..emenda {
                    let peso = q as f32 / emenda as f32;
                    for c in 0..canais {
                        let p = q * canais + c;
                        som.dados.push(self.cauda[p] * (1.0 - peso) + e[p] * peso);
                    }
                }
                som.dados.extend(&e[emenda * canais..passo * canais]);
                self.cauda.clear();
                self.cauda.extend(&e[passo * canais..trecho * canais]);
            }
            usado += anda;
        }
        self.entrada.drain(..usado * canais);
        self.pts += tempo(usado);
    }
}

/// Deslocamento em que a entrada mais se parece com a cauda.
fn melhor(cauda: &[f32], e: &[f32], canais: usize, emenda: usize, procura: usize) -> usize {
    // Um canal e metade das amostras bastam para comparar.
    let nota = |i: usize| {
        let (mut soma, mut forca) = (0.0f32, 1e-6f32);
        for q in (0..emenda).step_by(2) {
            let x = e[(i + q) * canais];
            soma += x * cauda[q * canais];
            forca += x * x;
        }
        soma / forca.sqrt()
    };
    let maior = |v: &mut dyn Iterator<Item = usize>| {
        v.map(|i| (nota(i), i))
            .fold((f32::MIN, 0), |a, b| if b.0 > a.0 { b } else { a })
            .1
    };
    let perto = maior(&mut (0..procura).step_by(3));
    maior(&mut (perto.saturating_sub(2)..(perto + 3).min(procura)))
}

#[cfg(test)]
mod testes {
    use super::*;

    /// Um tom de 440 Hz continua com 440 Hz e dura o esperado.
    #[test]
    fn mesma_altura_outra_duracao() {
        for v in [0.5, 1.25, 2.0] {
            let mut r = Ritmo::default();
            let mut saida = Vec::new();
            for bloco in 0..200 {
                let mut som = Som {
                    pts: bloco * 1024 * SEGUNDO / 48_000,
                    taxa: 48_000,
                    canais: 2,
                    dados: (0..1024)
                        .flat_map(|i| {
                            let t = (bloco * 1024 + i) as f32 / 48_000.0;
                            [(t * 440.0 * std::f32::consts::TAU).sin(); 2]
                        })
                        .collect(),
                };
                r.passar(&mut som, v);
                saida.extend(som.dados.iter().step_by(2).copied());
            }
            let segundos = saida.len() as f64 / 48_000.0;
            let esperado = 200.0 * 1024.0 / 48_000.0 / v;
            assert!(
                (segundos - esperado).abs() < 0.3,
                "{v}: {segundos} em vez de {esperado}"
            );
            let subidas = saida.windows(2).filter(|p| p[0] < 0.0 && p[1] >= 0.0).count() as f64;
            assert!(
                (subidas / segundos - 440.0).abs() < 8.0,
                "{v}: {} Hz",
                subidas / segundos
            );
            // Sem estalos nas emendas.
            let salto = saida.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0, f32::max);
            assert!(salto < 0.12, "{v}: salto de {salto}");
        }
    }
}
