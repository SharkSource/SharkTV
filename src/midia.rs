//! Controles de mídia do Windows: teclas de mídia, fones e o painel do volume.

use std::cell::Cell;
use windows::Foundation::{TypedEventHandler, Uri};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls, SystemMediaTransportControlsButton,
    SystemMediaTransportControlsButtonPressedEventArgs,
};
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows_core::{HSTRING, Ref, Result, factory};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Botao {
    Tocar,
    Pausar,
    Parar,
    Anterior,
    Proximo,
}

pub struct Midia {
    painel: SystemMediaTransportControls,
    aviso: i64,
    /// O último estado mostrado.
    estado: Cell<Option<bool>>,
}

impl Midia {
    /// `ao` é chamado de outra thread.
    pub fn nova(janela: isize, ao: impl Fn(Botao) + Send + Sync + 'static) -> Result<Self> {
        let fabrica = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
        // SAFETY: a janela é a do próprio app e continua aberta durante a chamada.
        let painel: SystemMediaTransportControls = unsafe { fabrica.GetForWindow(HWND(janela as _))? };
        let aviso = painel.ButtonPressed(&TypedEventHandler::new(
            move |_: Ref<SystemMediaTransportControls>, a: Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
                let botao = match a.ok()?.Button()? {
                    SystemMediaTransportControlsButton::Play => Botao::Tocar,
                    SystemMediaTransportControlsButton::Pause => Botao::Pausar,
                    SystemMediaTransportControlsButton::Stop => Botao::Parar,
                    SystemMediaTransportControlsButton::Previous => Botao::Anterior,
                    SystemMediaTransportControlsButton::Next => Botao::Proximo,
                    _ => return Ok(()),
                };
                ao(botao);
                Ok(())
            },
        ))?;
        painel.SetIsPlayEnabled(true)?;
        painel.SetIsPauseEnabled(true)?;
        painel.SetIsStopEnabled(true)?;
        Ok(Self {
            painel,
            aviso,
            estado: Cell::new(None),
        })
    }

    pub fn mostrar(&self, nome: &str, detalhe: &str, capa: Option<&str>, video: bool, vizinhos: bool) -> Result<()> {
        self.painel.SetIsPreviousEnabled(vizinhos)?;
        self.painel.SetIsNextEnabled(vizinhos)?;
        let d = self.painel.DisplayUpdater()?;
        d.ClearAll()?;
        let (nome, detalhe) = (HSTRING::from(nome), HSTRING::from(detalhe));
        if video {
            d.SetType(MediaPlaybackType::Video)?;
            let p = d.VideoProperties()?;
            p.SetTitle(&nome)?;
            p.SetSubtitle(&detalhe)?;
        } else {
            d.SetType(MediaPlaybackType::Music)?;
            let p = d.MusicProperties()?;
            p.SetTitle(&nome)?;
            p.SetArtist(&detalhe)?;
        }
        if let Some(c) = capa.and_then(|c| Uri::CreateUri(&HSTRING::from(c)).ok()) {
            d.SetThumbnail(&RandomAccessStreamReference::CreateFromUri(&c)?)?;
        }
        d.Update()
    }

    pub fn tocando(&self, sim: bool) {
        if self.estado.replace(Some(sim)) == Some(sim) {
            return;
        }
        _ = self.painel.SetIsEnabled(true);
        _ = self.painel.SetPlaybackStatus(if sim {
            MediaPlaybackStatus::Playing
        } else {
            MediaPlaybackStatus::Paused
        });
    }

    pub fn fechar(&self) {
        self.estado.set(None);
        _ = self.painel.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        _ = self.painel.SetIsEnabled(false);
    }
}

impl Drop for Midia {
    fn drop(&mut self) {
        self.fechar();
        _ = self.painel.RemoveButtonPressed(self.aviso);
    }
}
