//! Windows media controls (SMTC): media keys and the volume flyout's now-playing card, the
//! counterpart of the original's MPRIS bridge (`radio-mpris`).

use windows::core::{factory, Result, HSTRING};
use windows::Foundation::{EventRegistrationToken, TypedEventHandler};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls, SystemMediaTransportControlsButton,
    SystemMediaTransportControlsButtonPressedEventArgs,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;

use crate::model;
use crate::player::Status;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Play,
    Pause,
    Stop,
    Next,
    Previous,
}

pub struct MediaControls {
    controls: SystemMediaTransportControls,
    token: EventRegistrationToken,
}

impl MediaControls {
    /// Binds the controls to `window`. `on_button` runs on a system thread.
    pub fn new(window: HWND, on_button: impl Fn(Button) + Send + 'static) -> Result<Self> {
        let interop = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
        let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(window)? };
        let handler = TypedEventHandler::new(
            move |_: &Option<SystemMediaTransportControls>,
                  args: &Option<SystemMediaTransportControlsButtonPressedEventArgs>| {
                let button = match args.as_ref().map(|a| a.Button()).transpose()? {
                    Some(SystemMediaTransportControlsButton::Play) => Button::Play,
                    Some(SystemMediaTransportControlsButton::Pause) => Button::Pause,
                    Some(SystemMediaTransportControlsButton::Stop) => Button::Stop,
                    Some(SystemMediaTransportControlsButton::Next) => Button::Next,
                    Some(SystemMediaTransportControlsButton::Previous) => Button::Previous,
                    _ => return Ok(()),
                };
                on_button(button);
                Ok(())
            },
        );
        let token = controls.ButtonPressed(&handler)?;
        for enable in [
            SystemMediaTransportControls::SetIsPlayEnabled,
            SystemMediaTransportControls::SetIsPauseEnabled,
            SystemMediaTransportControls::SetIsStopEnabled,
            SystemMediaTransportControls::SetIsNextEnabled,
            SystemMediaTransportControls::SetIsPreviousEnabled,
        ] {
            enable(&controls, true)?;
        }
        controls.DisplayUpdater()?.SetType(MediaPlaybackType::Music)?;
        controls.SetIsEnabled(false)?;
        Ok(Self { controls, token })
    }

    /// Mirrors the player status: hidden until a queue exists, then station and track.
    pub fn update(&self, status: &Status) -> Result<()> {
        let playback = if !status.running {
            MediaPlaybackStatus::Closed
        } else if status.stopped {
            MediaPlaybackStatus::Stopped
        } else if status.paused {
            MediaPlaybackStatus::Paused
        } else {
            MediaPlaybackStatus::Playing
        };
        self.controls.SetIsEnabled(status.running)?;
        self.controls.SetPlaybackStatus(playback)?;
        let name = status.station.as_ref().map(|s| s.name.as_str()).unwrap_or("");
        let track = model::track_parts(&status.title, name);
        let (title, artist) = match (track.title.is_empty(), track.artist.is_empty()) {
            (true, _) => (name.to_owned(), String::new()),
            (false, true) => (track.title, name.to_owned()),
            (false, false) => (track.title, track.artist),
        };
        let display = self.controls.DisplayUpdater()?;
        let music = display.MusicProperties()?;
        music.SetTitle(&HSTRING::from(title))?;
        music.SetArtist(&HSTRING::from(artist))?;
        music.SetAlbumArtist(&HSTRING::from(name))?;
        display.Update()
    }
}

impl Drop for MediaControls {
    fn drop(&mut self) {
        let _ = self.controls.RemoveButtonPressed(self.token);
        let _ = self.controls.SetIsEnabled(false);
    }
}
