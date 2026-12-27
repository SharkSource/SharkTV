//! Decodificadores do Windows (Media Foundation), chamados direto pelo Rust.
//!
//! Os blocos `unsafe` são chamadas a objetos COM do Windows, que o próprio Rust segura enquanto são
//! usados: os ponteiros passados apontam para variáveis locais, vivas até a chamada voltar. O que
//! foge disto está explicado no lugar.

use super::cinema::{Dts, TrueHd};
use super::dolby::Dolby;
use super::tela::{Formato, Quadro, Tela};
use super::{Codec, Pacote, SEGUNDO, Tempo, Trilha};
use std::mem::ManuallyDrop;
use std::sync::{Arc, Once};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows_core::{Error, GUID, Interface, Result};

pub fn iniciar_mf() {
    static UMA_VEZ: Once = Once::new();
    UMA_VEZ.call_once(|| unsafe { _ = MFStartup(MF_VERSION, MFSTARTUP_LITE) });
}

pub fn iniciar_thread() {
    unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
    iniciar_mf();
}

/// Decodificador do Windows para o formato, se houver.
fn criar(categoria: GUID, tipo: GUID, sub: GUID) -> Result<IMFTransform> {
    let entrada = MFT_REGISTER_TYPE_INFO {
        guidMajorType: tipo,
        guidSubtype: sub,
    };
    let (mut lista, mut n) = (std::ptr::null_mut(), 0);
    // SAFETY: a lista tem `n` itens; cada um é lido uma vez, e a memória dela é devolvida no fim.
    unsafe {
        MFTEnumEx(
            categoria,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&entrada),
            None,
            &mut lista,
            &mut n,
        )?;
        let mut achado = Err(Error::from(MF_E_TOPO_CODEC_NOT_FOUND));
        for i in 0..n as usize {
            let ativador: Option<IMFActivate> = lista.add(i).read();
            if achado.is_err()
                && let Some(a) = ativador
            {
                achado = a.ActivateObject::<IMFTransform>();
            }
        }
        CoTaskMemFree(Some(lista as _));
        achado
    }
}

/// Entrada e saída comuns aos dois tipos.
struct Mft {
    t: IMFTransform,
    fornece: bool,
    tamanho_saida: u32,
}

/// Trocas de formato seguidas, sem nenhum dado no meio, antes de desistir.
const MUDANCAS: usize = 16;

enum Saida {
    Amostra(IMFSample),
    Faltam,
    Mudou,
}

impl Mft {
    fn preparar(&mut self) -> Result<()> {
        unsafe {
            let i = self.t.GetOutputStreamInfo(0)?;
            let marcas = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
            self.fornece = i.dwFlags & marcas != 0;
            self.tamanho_saida = i.cbSize;
        }
        Ok(())
    }

    fn comecar(&self) -> Result<()> {
        unsafe {
            self.t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            self.t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
        }
    }

    fn mensagem(&self, m: MFT_MESSAGE_TYPE) {
        unsafe { _ = self.t.ProcessMessage(m, 0) };
    }

    /// `false` quando ainda há saída para retirar antes.
    fn enviar(&self, p: &Pacote) -> Result<bool> {
        unsafe {
            if p.dados.is_empty() {
                return Ok(true);
            }
            let b = MFCreateMemoryBuffer(p.dados.len() as u32)?;
            let mut destino = std::ptr::null_mut();
            b.Lock(&mut destino, None, None)?;
            // SAFETY: o buffer foi criado com este tamanho.
            std::ptr::copy_nonoverlapping(p.dados.as_ptr(), destino, p.dados.len());
            b.Unlock()?;
            b.SetCurrentLength(p.dados.len() as u32)?;
            let a = MFCreateSample()?;
            a.AddBuffer(&b)?;
            a.SetSampleTime(p.pts)?;
            if p.chave {
                a.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
            }
            match self.t.ProcessInput(0, &a, 0) {
                Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(false),
                r => r.map(|()| true),
            }
        }
    }

    fn receber(&self) -> Result<Saida> {
        unsafe {
            let amostra = if self.fornece {
                None
            } else {
                let a = MFCreateSample()?;
                a.AddBuffer(&MFCreateAlignedMemoryBuffer(self.tamanho_saida.max(4096), 15)?)?;
                Some(a)
            };
            let mut s = [MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(amostra),
                ..Default::default()
            }];
            let mut estado = 0;
            let r = self.t.ProcessOutput(0, &mut s, &mut estado);
            let [mut s] = s;
            // SAFETY: cada campo é retirado uma vez só, e `s` não é mais usado.
            let amostra = ManuallyDrop::take(&mut s.pSample);
            ManuallyDrop::drop(&mut s.pEvents);
            match r {
                Ok(()) => Ok(amostra.map_or(Saida::Faltam, Saida::Amostra)),
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Saida::Faltam),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Saida::Mudou),
                Err(e) => Err(e),
            }
        }
    }
}

pub struct Video {
    mft: Mft,
    tela: Arc<Tela>,
    formato: Formato,
    pub trilha: Arc<Trilha>,
}

impl Video {
    pub fn novo(trilha: &Arc<Trilha>, tela: &Arc<Tela>) -> Result<Self> {
        let sub = match trilha.codec {
            Codec::H264 => MFVideoFormat_H264,
            Codec::Hevc => MFVideoFormat_HEVC,
            Codec::Av1 => MFVideoFormat_AV1,
            Codec::Vp9 => MFVideoFormat_VP90,
            _ => MFVideoFormat_MPEG2,
        };
        unsafe {
            let t = criar(MFT_CATEGORY_VIDEO_DECODER, MFMediaType_Video, sub)?;
            let mut na_gpu = false;
            if let Ok(a) = t.GetAttributes()
                && a.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0
            {
                na_gpu = t
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, tela.grafico.gerente.as_raw() as usize)
                    .is_ok();
            }
            let e = MFCreateMediaType()?;
            e.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            e.SetGUID(&MF_MT_SUBTYPE, &sub)?;
            e.SetUINT32(
                &MF_MT_INTERLACE_MODE,
                MFVideoInterlace_MixedInterlaceOrProgressive.0 as u32,
            )?;
            let (l, a) = if trilha.largura > 0 {
                (trilha.largura, trilha.altura)
            } else {
                (1920, 1080)
            };
            e.SetUINT64(&MF_MT_FRAME_SIZE, u64::from(l) << 32 | u64::from(a))?;
            t.SetInputType(0, &e, 0)?;
            if na_gpu && let Ok(a) = t.GetOutputStreamAttributes(0) {
                // Folga para os quadros que esperam a hora de aparecer.
                _ = a.SetUINT32(&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT, 6);
                _ = a.SetUINT32(&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT_PROGRESSIVE, 6);
            }
            let mut v = Self {
                mft: Mft {
                    t,
                    fornece: false,
                    tamanho_saida: 0,
                },
                tela: Arc::clone(tela),
                formato: Formato {
                    largura: 0,
                    altura: 0,
                    recorte: RECT::default(),
                    proporcao: (1, 1),
                    dxgi: DXGI_FORMAT_NV12,
                    cor: DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                },
                trilha: Arc::clone(trilha),
            };
            v.combinar_saida()?;
            v.mft.comecar()?;
            Ok(v)
        }
    }

    fn combinar_saida(&mut self) -> Result<()> {
        unsafe {
            for i in 0.. {
                let t = self.mft.t.GetOutputAvailableType(0, i)?;
                let sub = t.GetGUID(&MF_MT_SUBTYPE)?;
                if sub == MFVideoFormat_NV12 || sub == MFVideoFormat_P010 {
                    self.mft.t.SetOutputType(0, &t, 0)?;
                    self.formato = ler_formato(&t, sub == MFVideoFormat_P010);
                    return self.mft.preparar();
                }
            }
        }
        Err(Error::from(MF_E_INVALIDMEDIATYPE))
    }

    pub fn enviar(&mut self, p: &Pacote) -> Result<bool> {
        self.mft.enviar(p)
    }

    /// `None`: precisa de mais dados.
    pub fn receber(&mut self) -> Result<Option<Quadro>> {
        for _ in 0..MUDANCAS {
            match self.mft.receber()? {
                Saida::Faltam => return Ok(None),
                Saida::Mudou => self.combinar_saida()?,
                Saida::Amostra(a) => return self.quadro(a).map(Some),
            }
        }
        Err(Error::from(MF_E_TRANSFORM_STREAM_CHANGE))
    }

    pub fn limpar(&self) {
        self.mft.mensagem(MFT_MESSAGE_COMMAND_FLUSH);
    }

    pub fn drenar(&self) {
        self.mft.mensagem(MFT_MESSAGE_NOTIFY_END_OF_STREAM);
        self.mft.mensagem(MFT_MESSAGE_COMMAND_DRAIN);
    }

    fn quadro(&self, a: IMFSample) -> Result<Quadro> {
        unsafe {
            let pts = a.GetSampleTime().unwrap_or(0);
            let campos = if a.GetUINT32(&MFSampleExtension_Interlaced).unwrap_or(0) == 0 {
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE
            } else if a.GetUINT32(&MFSampleExtension_BottomFieldFirst).unwrap_or(0) == 0 {
                D3D11_VIDEO_FRAME_FORMAT_INTERLACED_TOP_FIELD_FIRST
            } else {
                D3D11_VIDEO_FRAME_FORMAT_INTERLACED_BOTTOM_FIELD_FIRST
            };
            let b = a.GetBufferByIndex(0)?;
            let (textura, indice, amostra) = if let Ok(d) = b.cast::<IMFDXGIBuffer>() {
                let mut bruto = std::ptr::null_mut();
                d.GetResource(&ID3D11Texture2D::IID, &mut bruto)?;
                // SAFETY: a chamada acima deu certo e entregou uma referência só para nós.
                (ID3D11Texture2D::from_raw(bruto), d.GetSubresourceIndex()?, Some(a))
            } else {
                (self.enviar_para_gpu(&b)?, 0, None)
            };
            Ok(Quadro {
                pts,
                textura,
                indice,
                formato: self.formato,
                campos,
                _amostra: amostra,
            })
        }
    }

    /// Sem decodificação na GPU, o quadro sai na memória comum e é copiado.
    unsafe fn enviar_para_gpu(&self, b: &IMFMediaBuffer) -> Result<ID3D11Texture2D> {
        let g = &self.tela.grafico;
        unsafe {
            let mut t = None;
            g.dispositivo.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: self.formato.largura,
                    Height: self.formato.altura,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: self.formato.dxgi,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_DECODER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut t),
            )?;
            let t = t.unwrap();
            if let Ok(d) = b.cast::<IMF2DBuffer>() {
                let (mut inicio, mut passo) = (std::ptr::null_mut(), 0);
                d.Lock2D(&mut inicio, &mut passo)?;
                if passo > 0 {
                    g.contexto.UpdateSubresource(&t, 0, None, inicio as _, passo as u32, 0);
                }
                d.Unlock2D()?;
            } else {
                let (mut inicio, mut n) = (std::ptr::null_mut(), 0);
                b.Lock(&mut inicio, None, Some(&mut n))?;
                let passo = self.formato.largura * if self.formato.dxgi == DXGI_FORMAT_P010 { 2 } else { 1 };
                // Luz em todas as linhas e cor na metade delas.
                let cabe = u64::from(n) >= u64::from(passo) * u64::from(self.formato.altura) * 3 / 2;
                if cabe {
                    g.contexto.UpdateSubresource(&t, 0, None, inicio as _, passo, 0);
                }
                b.Unlock()?;
                if !cabe {
                    return Err(Error::from(MF_E_BUFFERTOOSMALL));
                }
            }
            Ok(t)
        }
    }
}

fn ler_formato(t: &IMFMediaType, dez_bits: bool) -> Formato {
    unsafe {
        let par = |g: &GUID| t.GetUINT64(g).map(|v| ((v >> 32) as u32, v as u32)).ok();
        let (largura, altura) = par(&MF_MT_FRAME_SIZE).unwrap_or((1920, 1080));
        let mut recorte = RECT {
            left: 0,
            top: 0,
            right: largura as i32,
            bottom: altura as i32,
        };
        // MFVideoArea: dois deslocamentos (fração, inteiro) de 16 bits e o tamanho.
        let mut area = [0u8; 16];
        if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None).is_ok() {
            let curto = |p: usize| i32::from(i16::from_le_bytes([area[p], area[p + 1]]));
            let longo = |p: usize| i32::from_le_bytes(area[p..p + 4].try_into().unwrap());
            let (x, y, l, a) = (curto(2), curto(6), longo(8), longo(12));
            if l > 0 && a > 0 && x + l <= largura as i32 && y + a <= altura as i32 {
                recorte = RECT {
                    left: x,
                    top: y,
                    right: x + l,
                    bottom: y + a,
                };
            }
        }
        let numero = |g: &GUID| t.GetUINT32(g).unwrap_or(0) as i32;
        let hdr = numero(&MF_MT_TRANSFER_FUNCTION) == MFVideoTransFunc_2084.0;
        let matriz = numero(&MF_MT_YUV_MATRIX);
        let cheia = numero(&MF_MT_VIDEO_NOMINAL_RANGE) == MFNominalRange_0_255.0;
        let cor = if hdr {
            DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_LEFT_P2020
        } else if matriz == MFVideoTransferMatrix_BT2020_10.0 || matriz == MFVideoTransferMatrix_BT2020_12.0 {
            DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P2020
        } else if matriz == MFVideoTransferMatrix_BT601.0 || (matriz == 0 && altura <= 576) {
            if cheia {
                DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P601
            } else {
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601
            }
        } else if cheia {
            DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709
        } else {
            DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709
        };
        Formato {
            largura,
            altura,
            recorte,
            proporcao: par(&MF_MT_PIXEL_ASPECT_RATIO)
                .filter(|p| p.0 > 0 && p.1 > 0)
                .unwrap_or((1, 1)),
            dxgi: if dez_bits { DXGI_FORMAT_P010 } else { DXGI_FORMAT_NV12 },
            cor,
        }
    }
}

/// Som decodificado, em f32 intercalado.
#[derive(Default)]
pub struct Som {
    pub pts: Tempo,
    pub taxa: u32,
    pub canais: u32,
    pub dados: Vec<f32>,
}

pub struct Audio {
    motor: Motor,
    pub trilha: Arc<Trilha>,
}

enum Motor {
    Windows(DoWindows),
    Dolby(Dolby),
    Dts(Dts),
    TrueHd(Box<TrueHd>),
}

impl Audio {
    pub fn novo(trilha: &Arc<Trilha>) -> Result<Self> {
        let motor = match trilha.codec {
            Codec::Ac3 | Codec::Eac3 => Dolby::novo(trilha).map(Motor::Dolby),
            Codec::Dts => Some(Motor::Dts(Dts::default())),
            Codec::TrueHd => TrueHd::novo().map(|d| Motor::TrueHd(Box::new(d))),
            _ => None,
        };
        Ok(Self {
            motor: match motor {
                Some(m) => m,
                None => Motor::Windows(DoWindows::novo(trilha)?),
            },
            trilha: Arc::clone(trilha),
        })
    }

    pub fn limpar(&mut self) {
        match &mut self.motor {
            Motor::Windows(d) => d.limpar(),
            Motor::Dolby(d) => d.limpar(),
            Motor::Dts(d) => d.limpar(),
            Motor::TrueHd(d) => d.limpar(),
        }
    }

    /// Decodifica um quadro; o resultado substitui `som`.
    pub fn decodificar(&mut self, p: &Pacote, som: &mut Som) -> Result<()> {
        som.dados.clear();
        som.pts = p.pts;
        match &mut self.motor {
            Motor::Windows(d) => return d.decodificar(p, som),
            Motor::Dolby(d) => d.decodificar(p, som),
            Motor::Dts(d) => d.decodificar(p, som),
            Motor::TrueHd(d) => d.decodificar(p, som),
        }
        Ok(())
    }
}

struct DoWindows {
    mft: Mft,
    taxa: u32,
    canais: u32,
    flutuante: bool,
}

impl DoWindows {
    fn novo(trilha: &Trilha) -> Result<Self> {
        let sub = match trilha.codec {
            Codec::Aac => MFAudioFormat_AAC,
            Codec::Ac3 => MFAudioFormat_Dolby_AC3,
            Codec::Eac3 => MFAudioFormat_Dolby_DDPlus,
            Codec::Opus => MFAudioFormat_Opus,
            _ => MFAudioFormat_MP3,
        };
        unsafe {
            let t = criar(MFT_CATEGORY_AUDIO_DECODER, MFMediaType_Audio, sub)?;
            let e = MFCreateMediaType()?;
            e.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            e.SetGUID(&MF_MT_SUBTYPE, &sub)?;
            e.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, trilha.taxa)?;
            e.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, trilha.canais)?;
            match trilha.codec {
                Codec::Aac => {
                    e.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                    e.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
                    // Fim de HEAACWAVEINFO (12 bytes) e a configuração do AAC.
                    let mut extra = vec![0; 12];
                    extra[2] = 0xFE;
                    extra.extend(&trilha.config);
                    e.SetBlob(&MF_MT_USER_DATA, &extra)?;
                }
                Codec::Mp3 => {
                    e.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 1)?;
                    e.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?;
                    // Fim de MPEGLAYER3WAVEFORMAT.
                    e.SetBlob(&MF_MT_USER_DATA, &[1, 0, 2, 0, 0, 0, 0, 6, 1, 0, 0, 0])?;
                }
                Codec::Opus if !trilha.config.is_empty() => e.SetBlob(&MF_MT_USER_DATA, &trilha.config)?,
                _ => {}
            }
            t.SetInputType(0, &e, 0)?;
            let mut a = Self {
                mft: Mft {
                    t,
                    fornece: false,
                    tamanho_saida: 0,
                },
                taxa: 0,
                canais: 0,
                flutuante: false,
            };
            a.combinar_saida()?;
            a.mft.comecar()?;
            Ok(a)
        }
    }

    fn combinar_saida(&mut self) -> Result<()> {
        unsafe {
            // Prefere f32; PCM de 16 bits serve se for o único.
            let mut melhor: Option<(bool, IMFMediaType)> = None;
            for i in 0.. {
                let Ok(t) = self.mft.t.GetOutputAvailableType(0, i) else {
                    break;
                };
                let sub = t.GetGUID(&MF_MT_SUBTYPE)?;
                let bits = t.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(0);
                if sub == MFAudioFormat_Float && bits == 32 {
                    melhor = Some((true, t));
                    break;
                }
                if sub == MFAudioFormat_PCM && bits == 16 && melhor.is_none() {
                    melhor = Some((false, t));
                }
            }
            let (flutuante, t) = melhor.ok_or_else(|| Error::from(MF_E_INVALIDMEDIATYPE))?;
            self.mft.t.SetOutputType(0, &t, 0)?;
            self.flutuante = flutuante;
            self.taxa = t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
            self.canais = t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
        }
        self.mft.preparar()
    }

    fn limpar(&self) {
        self.mft.mensagem(MFT_MESSAGE_COMMAND_FLUSH);
    }

    fn decodificar(&mut self, p: &Pacote, som: &mut Som) -> Result<()> {
        // Um quadro estragado não derruba o som: segue no próximo.
        if !self.mft.enviar(p)? {
            self.limpar();
            return Ok(());
        }
        let mut mudancas = 0;
        loop {
            match self.mft.receber()? {
                Saida::Faltam => break,
                Saida::Mudou if mudancas == MUDANCAS => return Err(Error::from(MF_E_TRANSFORM_STREAM_CHANGE)),
                Saida::Mudou => {
                    mudancas += 1;
                    self.combinar_saida()?;
                }
                // SAFETY: o ponteiro e o tamanho vêm de `Lock` e só são usados antes do `Unlock`; a
                // memória do Media Foundation é alinhada para os dois tipos.
                Saida::Amostra(a) => unsafe {
                    if som.dados.is_empty()
                        && let Ok(t) = a.GetSampleTime()
                        && (t - p.pts).abs() < SEGUNDO
                    {
                        som.pts = t;
                    }
                    let b = a.ConvertToContiguousBuffer()?;
                    let (mut inicio, mut n) = (std::ptr::null_mut(), 0);
                    b.Lock(&mut inicio, None, Some(&mut n))?;
                    let n = if inicio.is_null() { 0 } else { n as usize };
                    if n == 0 {
                        b.Unlock()?;
                        continue;
                    }
                    if self.flutuante {
                        som.dados
                            .extend(std::slice::from_raw_parts(inicio as *const f32, n / 4));
                    } else {
                        let v = std::slice::from_raw_parts(inicio as *const i16, n / 2);
                        som.dados.extend(v.iter().map(|&x| f32::from(x) / 32768.0));
                    }
                    b.Unlock()?;
                },
            }
        }
        som.taxa = self.taxa;
        som.canais = self.canais;
        Ok(())
    }
}
