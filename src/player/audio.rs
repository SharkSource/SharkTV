//! Saída de som pelo WASAPI compartilhado.
//!
//! Os blocos `unsafe` são chamadas a objetos COM do Windows, que o próprio Rust segura enquanto são
//! usados: os ponteiros passados apontam para variáveis locais, vivas até a chamada voltar. O que
//! foge disto está explicado no lugar.

use super::{SEGUNDO, Tempo};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ,
};
use windows_core::{GUID, HSTRING, PWSTR, Result};

/// Folga de som na placa: permite acordar só ~16 vezes por segundo.
const FOLGA: Tempo = 3 * SEGUNDO / 10;

/// Uma caixa de som, um fone ou um monitor com som.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saida {
    /// O código do Windows, que continua o mesmo ao desligar e ligar.
    pub id: String,
    /// Guardado também, para dizer qual é a que está desconectada.
    pub nome: String,
}

pub struct Placa {
    enumerador: IMMDeviceEnumerator,
    /// A que o usuário escolheu; nada é a padrão do Windows.
    escolhida: Option<String>,
    /// A que está em uso.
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

/// Copia o texto que o Windows alocou e devolve a memória dele.
fn copiar(p: PWSTR) -> String {
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

fn id(d: &IMMDevice) -> Result<String> {
    unsafe { d.GetId().map(copiar) }
}

fn nome(d: &IMMDevice) -> Result<String> {
    unsafe {
        let mut v = d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?;
        let n = PropVariantToStringAlloc(&v).map(copiar);
        _ = PropVariantClear(&mut v);
        n
    }
}

fn enumerador() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// A saída a usar agora: a escolhida ou, enquanto ela estiver desconectada, a padrão do Windows.
fn achar(e: &IMMDeviceEnumerator, escolhida: Option<&str>) -> Result<IMMDevice> {
    unsafe {
        if let Some(i) = escolhida
            && let Ok(d) = e.GetDevice(&HSTRING::from(i))
            && d.GetState() == Ok(DEVICE_STATE_ACTIVE)
        {
            return Ok(d);
        }
        e.GetDefaultAudioEndpoint(eRender, eMultimedia)
    }
}

fn listar() -> Result<Vec<Saida>> {
    let saida = |d: IMMDevice| -> Result<Saida> {
        Ok(Saida {
            id: id(&d)?,
            nome: nome(&d)?,
        })
    };
    unsafe {
        let v = enumerador()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        // Uma que acabou de sair não esconde as outras.
        Ok((0..v.GetCount()?)
            .filter_map(|i| v.Item(i).and_then(saida).ok())
            .collect())
    }
}

/// As saídas de som conectadas, por nome. Chame fora da thread da janela.
pub fn saidas() -> Vec<Saida> {
    unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut v = listar().unwrap_or_default();
    v.sort_by_cached_key(|s| (s.nome.to_lowercase(), s.id.clone()));
    v
}

impl Placa {
    pub fn abrir(taxa: u32, canais: u32, escolhida: Option<&str>) -> Result<Self> {
        unsafe {
            let enumerador = enumerador()?;
            let d = achar(&enumerador, escolhida)?;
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
                escolhida: escolhida.map(Into::into),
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

    /// O usuário trocou de fone ou caixa de som no Windows, ou a saída escolhida saiu ou voltou.
    pub fn trocou(&mut self) -> bool {
        if self.conferida.elapsed() < Duration::from_secs(2) {
            return false;
        }
        self.conferida = Instant::now();
        achar(&self.enumerador, self.escolhida.as_deref())
            .and_then(|d| id(&d))
            .is_ok_and(|n| n != self.id)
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

#[cfg(test)]
mod testes {
    use super::*;

    /// Só abre, sem tocar. Sem placa de som, como nas máquinas do GitHub, não há o que conferir.
    #[test]
    fn cada_saida_abre_a_sua_placa() {
        let v = saidas();
        for s in &v {
            // Outro programa pode estar com ela só para si.
            if let Ok(p) = Placa::abrir(48000, 2, Some(&s.id)) {
                assert_eq!(p.id, s.id);
            }
        }
        if let Ok(padrao) = Placa::abrir(48000, 2, None) {
            assert!(v.iter().any(|s| s.id == padrao.id && !s.nome.is_empty()));
            let sumida = Placa::abrir(48000, 2, Some("{0.0.0.00000000}.{nenhuma}")).unwrap();
            assert_eq!(sumida.id, padrao.id);
        }
    }
}
