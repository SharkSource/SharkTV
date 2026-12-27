//! Saída de som pelo WASAPI compartilhado.
//!
//! Os blocos `unsafe` são chamadas a objetos COM do Windows, que o próprio Rust segura enquanto são
//! usados: os ponteiros passados apontam para variáveis locais, vivas até a chamada voltar. O que
//! foge disto está explicado no lugar.

use super::{SEGUNDO, Tempo};
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows_core::{GUID, Result};

/// Folga de som na placa: permite acordar só ~16 vezes por segundo.
const FOLGA: Tempo = 3 * SEGUNDO / 10;

pub struct Placa {
    enumerador: IMMDeviceEnumerator,
    id: String,
    cliente: IAudioClient,
    saida: IAudioRenderClient,
    volume: ISimpleAudioVolume,
    pub taxa: u32,
    pub canais: u32,
    tamanho: u32,
    latencia: Tempo,
    tocando: bool,
    volume_atual: f32,
    conferida: Instant,
}

fn id(d: &IMMDevice) -> Result<String> {
    unsafe {
        let p = d.GetId()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        Ok(s)
    }
}

impl Placa {
    pub fn abrir(taxa: u32, canais: u32) -> Result<Self> {
        unsafe {
            let enumerador: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let d = enumerador.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let cliente: IAudioClient = d.Activate(CLSCTX_ALL, None)?;
            // Posição das caixas: mono, estéreo, ... 5.1 e 7.1, na ordem do AAC decodificado.
            let caixas = match canais {
                1 => 0x4,
                2 => 0x3,
                3 => 0x7,
                4 => 0x33,
                5 => 0x37,
                6 => 0x3F,
                8 => 0x63F,
                _ => 0,
            };
            let bloco = canais * 4;
            let f = WAVEFORMATEXTENSIBLE {
                Format: WAVEFORMATEX {
                    wFormatTag: 0xFFFE,
                    nChannels: canais as u16,
                    nSamplesPerSec: taxa,
                    nAvgBytesPerSec: taxa * bloco,
                    nBlockAlign: bloco as u16,
                    wBitsPerSample: 32,
                    cbSize: 22,
                },
                Samples: WAVEFORMATEXTENSIBLE_0 {
                    wValidBitsPerSample: 32,
                },
                dwChannelMask: caixas,
                SubFormat: GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71),
            };
            cliente.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                FOLGA,
                0,
                (&raw const f).cast(),
                None,
            )?;
            Ok(Self {
                id: id(&d)?,
                enumerador,
                saida: cliente.GetService()?,
                volume: cliente.GetService()?,
                taxa,
                canais,
                tamanho: cliente.GetBufferSize()?,
                latencia: cliente.GetStreamLatency().unwrap_or(0) + SEGUNDO / 100,
                cliente,
                tocando: false,
                volume_atual: -1.0,
                conferida: Instant::now(),
            })
        }
    }

    /// O usuário trocou de fone ou caixa de som.
    pub fn trocou(&mut self) -> bool {
        if self.conferida.elapsed() < Duration::from_secs(2) {
            return false;
        }
        self.conferida = Instant::now();
        unsafe {
            self.enumerador
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .and_then(|d| id(&d))
                .is_ok_and(|n| n != self.id)
        }
    }

    pub fn volume(&mut self, v: f32) {
        if v != self.volume_atual {
            self.volume_atual = v;
            unsafe { _ = self.volume.SetMasterVolume(v, std::ptr::null()) };
        }
    }

    fn tempo(&self, quadros: u32) -> Tempo {
        i64::from(quadros) * SEGUNDO / i64::from(self.taxa)
    }

    /// Quanto falta para o próximo som escrito ser ouvido.
    pub fn atraso(&self) -> Result<Tempo> {
        Ok(self.tempo(unsafe { self.cliente.GetCurrentPadding()? }) + self.latencia)
    }

    /// Quadros que cabem agora.
    pub fn livre(&self) -> Result<usize> {
        Ok((self.tamanho - unsafe { self.cliente.GetCurrentPadding()? }) as usize)
    }

    /// Escreve som, ou silêncio quando `dados` está vazio.
    pub fn escrever(&self, dados: &[f32], silencio: usize) -> Result<()> {
        let canais = self.canais as usize;
        let n = if dados.is_empty() {
            silencio
        } else {
            dados.len() / canais
        };
        if n == 0 {
            return Ok(());
        }
        unsafe {
            let p = self.saida.GetBuffer(n as u32)?;
            let marca = if dados.is_empty() {
                AUDCLNT_BUFFERFLAGS_SILENT.0 as u32
            } else {
                // SAFETY: `GetBuffer` deu lugar para `n` quadros de `canais` números, no máximo `dados`.
                std::ptr::copy_nonoverlapping(dados.as_ptr(), p.cast(), n * canais);
                0
            };
            self.saida.ReleaseBuffer(n as u32, marca)
        }
    }

    pub fn tocar(&mut self) -> Result<()> {
        if !self.tocando {
            unsafe { self.cliente.Start()? };
            self.tocando = true;
        }
        Ok(())
    }

    pub fn pausar(&mut self) {
        if self.tocando {
            unsafe { _ = self.cliente.Stop() };
            self.tocando = false;
        }
    }

    pub fn esvaziar(&mut self) {
        self.pausar();
        unsafe { _ = self.cliente.Reset() };
    }
}
