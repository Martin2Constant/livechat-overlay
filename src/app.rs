use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment;

use crate::{
    Bus, Event, autorun,
    desktop::Desktop,
    media::{self, Chat, Media},
    settings::{Change, Format, Settings},
    socket,
    tray::Action,
    webview::{self, Page, View},
};

const CORNERS: [&str; 4] = ["top right", "bottom right", "bottom left", "top left"];
const LABELS: [&str; 4] = ["HAUT DROITE", "BAS DROITE", "BAS GAUCHE", "HAUT GAUCHE"];

#[cfg(test)]
#[path = "native_test.rs"]
mod native_test;

#[test]
fn minimum_youtube_frame_and_format_override() {
    let mut settings = Settings {
        scale: 0.3,
        ..Default::default()
    };
    for (format, short, portrait) in [
        (Format::Auto, true, true),
        (Format::Auto, false, false),
        (Format::Portrait, false, true),
        (Format::Landscape, true, false),
    ] {
        settings.youtube_format = format;
        let frame = layout(&settings, short);
        let height = frame["min"].as_f64().unwrap() * settings.scale;
        let width = height * frame["ratio"].as_f64().unwrap();
        assert!(width >= 200.0 && height >= 200.0);
        assert_eq!(height > width, portrait);
    }
}

fn layout(s: &Settings, short: bool) -> Value {
    let portrait =
        s.youtube_format == Format::Portrait || (s.youtube_format == Format::Auto && short);
    let ratio: f64 = if portrait { 9.0 / 16.0 } else { 16.0 / 9.0 };
    json!({
        "settings": s, "corner": CORNERS[s.position_index as usize],
        "ratio": ratio, "min": (200.0 / ratio.min(1.0) / s.scale).ceil(),
        "max": if portrait { 600 } else { 450 }
    })
}

pub struct App {
    // Les vues doivent être détruites avant leurs fenêtres parentes.
    overlay: View,
    config: Option<View>,
    instagram: Option<View>,
    env: ICoreWebView2Environment,
    desktop: Desktop,
    bus: Bus,
    path: PathBuf,
    settings: Settings,
    revision: u64,
    save_at: Option<Instant>,
    save_error: bool,
    online: Option<bool>,
    announced: bool,
    test: bool,
    ready: bool,
    id: u64,
    active: bool,
    short: bool,
    resolving: Option<JoinHandle<()>>,
    expires: Option<Instant>,
    loading: bool,
}

impl App {
    pub fn new(bus: Bus, path: PathBuf, cache: PathBuf, test: bool) -> Result<Self> {
        let settings = Settings::load(&path);
        let desktop = Desktop::new(bus.clone(), test)?;
        let env = webview::environment(&cache)
            .context("Vérifiez l’installation du runtime Microsoft Edge WebView2.")?;
        let overlay = View::new(&env, desktop.overlay, Page::Overlay, bus.clone(), None)?;
        Ok(Self {
            overlay,
            config: None,
            instagram: None,
            env,
            desktop,
            bus,
            path,
            save_error: settings.is_err(),
            settings: settings.unwrap_or_default(),
            revision: 0,
            save_at: None,
            online: None,
            announced: false,
            test,
            ready: false,
            id: 0,
            active: false,
            short: false,
            resolving: None,
            expires: Some(Instant::now() + Duration::from_secs(30)),
            loading: false,
        })
    }

    fn config_post(&self, value: Value) -> Result<()> {
        if let Some(view) = &self.config {
            view.post(value)?;
        }
        Ok(())
    }

    fn connection(&self) -> Result<()> {
        let label = match self.online {
            Some(true) => "Bot connecté",
            Some(false) => "Reconnexion…",
            None => "Connexion au bot…",
        };
        self.config_post(json!({ "connection":label, "online":self.online }))
    }

    fn refresh(&self) -> Result<()> {
        let mut state = layout(&self.settings, self.short);
        if self.ready {
            self.overlay.post(state.clone())?;
        }
        state["revision"] = json!(self.revision);
        self.config_post(state)
    }

    fn status(&self, message: &str) -> Result<()> {
        if self.save_error {
            self.config_post(json!({"error":true, "status":"Réglages non enregistrés. Vérifiez le fichier settings.json."}))
        } else {
            self.config_post(json!({"status":message}))
        }
    }

    pub fn flush(&mut self) -> Result<()> {
        if self.save_at.take().is_some() || self.save_error {
            self.settings
                .save(&self.path)
                .context("Impossible d’enregistrer les réglages")?;
            self.save_error = false;
        }
        Ok(())
    }

    pub fn tick(&mut self) -> Result<Option<Instant>> {
        let now = Instant::now();
        if self.save_at.is_some_and(|t| t <= now) {
            self.save_error = self.flush().is_err();
            self.status("Réglages enregistrés.")?;
            if self.save_error {
                self.overlay
                    .post(json!({"osd":"ÉCHEC DE L’ENREGISTREMENT"}))?;
            }
        }
        if self.expires.is_some_and(|t| t <= now) {
            anyhow::ensure!(self.ready, "La vue de l’overlay ne répond pas.");
            if self.loading {
                self.error("Délai de chargement dépassé")?;
            } else {
                self.stop()?;
            }
        }
        Ok(self.save_at.into_iter().chain(self.expires).min())
    }

    fn change(&mut self, change: Change) -> Result<()> {
        if self.settings.apply(change) {
            self.save_at = Some(Instant::now() + Duration::from_millis(180));
            self.status("Enregistrement…")?;
        }
        self.refresh()
    }

    fn action(&mut self, action: Action) -> Result<()> {
        let step = |v: f64, up| ((v * 100.0).round() + if up { 10.0 } else { -10.0 }) / 100.0;
        let s = &self.settings;
        let (change, label, level) = match action {
            Action::Settings => {
                if self.config.is_none() {
                    self.config = Some(View::new(
                        &self.env,
                        self.desktop.config,
                        Page::Config,
                        self.bus.clone(),
                        None,
                    )?);
                }
                self.desktop.open_settings();
                if let Some(view) = &self.config {
                    view.focus()?;
                }
                return Ok(());
            }
            Action::Stop => return self.stop(),
            Action::Position => {
                let i = (s.position_index + 1) % 4;
                (Change::Position(i), LABELS[i as usize].to_owned(), None)
            }
            Action::Larger | Action::Smaller => {
                let v = step(s.scale, action == Action::Larger).clamp(0.3, 1.5);
                (
                    Change::Scale(v),
                    format!("ZOOM {:.0} %", v * 100.0),
                    Some((v - 0.3) / 1.2),
                )
            }
            Action::Louder | Action::Quieter => {
                let v = step(s.volume, action == Action::Louder).clamp(0.0, 1.0);
                (
                    Change::Volume(v),
                    format!("VOLUME {:.0} %", v * 100.0),
                    Some(v),
                )
            }
            Action::Quit => return Ok(()),
        };
        self.change(change)?;
        self.overlay
            .post(json!({"osd":label, "level":level.map(|v| (v*10.0).round()*10.0)}))
    }

    fn form(&mut self, data: Value) -> Result<()> {
        match data.as_str() {
            Some("ready") => {
                self.revision = 0;
                self.refresh()?;
                self.connection()?;
                self.config_post(
                    json!({"login":if self.test { None } else { autorun::enabled().ok() }}),
                )?;
                self.status("Réglages appliqués en direct.")
            }
            Some("preview") => {
                self.notice("APERÇU · LIVECHAT", "Votre overlay apparaît ici !", 10)?;
                self.status("Message de test affiché pendant 10 secondes.")
            }
            Some("stop") => {
                self.stop()?;
                self.status("Média arrêté.")
            }
            _ => {
                if let Some(enabled) = data["login"].as_bool()
                    && !self.test
                {
                    let result = autorun::set(enabled);
                    let actual = autorun::enabled().ok();
                    if result.is_err() || actual != Some(enabled) {
                        return self.config_post(json!({"login":actual, "status":"Impossible de modifier le démarrage Windows.", "error":true}));
                    }
                    self.status("Démarrage Windows mis à jour.")?;
                } else if let Ok(change) = serde_json::from_value(data["change"].clone()) {
                    self.revision = data["revision"].as_u64().unwrap_or_default();
                    self.change(change)?;
                }
                Ok(())
            }
        }
    }

    fn clear(&mut self) {
        self.id += 1;
        self.desktop.hide_stop();
        self.active = false;
        self.short = false;
        self.expires = None;
        self.loading = false;
        self.instagram = None;
        if let Some(task) = self.resolving.take() {
            task.abort();
        }
    }

    fn stop(&mut self) -> Result<()> {
        self.clear();
        self.overlay.post(json!({"id":self.id,"show":null}))
    }

    fn timer(&mut self, seconds: u64, loading: bool) {
        self.loading = loading;
        self.expires = Some(Instant::now() + Duration::from_secs(seconds));
    }

    fn notice(&mut self, author: &str, text: &str, seconds: u64) -> Result<()> {
        self.clear();
        self.desktop.show_overlay()?;
        self.timer(seconds, false);
        self.overlay
            .post(json!({"id":self.id, "active":false, "show":{"author":author,"text":text}}))
    }

    fn error(&mut self, message: &str) -> Result<()> {
        self.notice("MÉDIA", message, 5)
    }

    fn show(&mut self, mut chat: Chat) -> Result<()> {
        self.clear();
        self.desktop.show_overlay()?;
        let id = self.id;
        self.active = true;
        let media = chat.media.take();
        self.short = matches!(media, Some(Media::YouTube { portrait: true, .. }));
        self.timer(30, true);
        let mut data = layout(&self.settings, self.short);
        data["id"] = json!(id);
        data["show"] = json!(chat);
        data["active"] = json!(true);
        match media {
            None => self.timer(10, false),
            Some(Media::Invalid) => return self.error("Adresse du média invalide"),
            Some(source @ (Media::Twitter(_) | Media::TikTok(_))) => {
                let sender = self.bus.clone();
                self.resolving = Some(tokio::spawn(async move {
                    sender.send(Event::Resolved(id, media::resolve(source).await));
                }));
            }
            Some(Media::Instagram(url)) => {
                self.overlay.post(data)?;
                self.timer(20, true);
                match View::new(
                    &self.env,
                    self.desktop.overlay,
                    Page::Instagram(id),
                    self.bus.clone(),
                    Some(url),
                ) {
                    Ok(view) => self.instagram = Some(view),
                    Err(_) => return self.error("Instagram indisponible"),
                }
                return Ok(());
            }
            Some(source) => data["source"] = json!(source),
        }
        self.overlay.post(data)
    }

    fn resolved(&mut self, url: Option<String>) -> Result<()> {
        self.resolving = None;
        self.instagram = None;
        let Some(url) = url.as_deref().and_then(media::safe_url) else {
            return self.error("Vidéo introuvable ou accès refusé");
        };
        self.timer(30, true);
        self.overlay
            .post(json!({"id":self.id, "source":Media::Video(url.into())}))
    }

    fn player(&mut self, data: Value) -> Result<()> {
        if data == "ready" && !self.ready {
            self.ready = true;
            self.expires = None;
            self.refresh()?;
            self.desktop.show_overlay()?;
            if !self.test {
                let sender = self.bus.clone();
                tokio::spawn(socket::run(move |event| sender.receive(event)));
            }
            return Ok(());
        }
        if data["id"].as_u64() != Some(self.id) || !self.active {
            return Ok(());
        }
        match data["event"].as_str() {
            Some("bounds") => {
                if let (Some(x), Some(y)) = (data["x"].as_f64(), data["y"].as_f64()) {
                    self.desktop.show_stop(x, y)?;
                }
            }
            Some("ended") => self.stop()?,
            Some("loaded") => self.timer(10, false),
            Some("playing") => {
                self.expires = None;
                self.loading = false;
            }
            Some("waiting") if !self.loading => self.timer(30, true),
            Some("blocked") => self.error("Lecture automatique bloquée")?,
            Some("error") => match data["code"].as_i64() {
                Some(code @ (101 | 150)) => self.error(&format!(
                    "YouTube · Connexion requise ou intégration refusée (code {code})"
                ))?,
                Some(code) => self.error(&format!("YouTube indisponible (code {code})"))?,
                None => self.error("Impossible de lire ce média")?,
            },
            _ => {}
        }
        Ok(())
    }

    pub fn handle(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Action(action) => self.action(action)?,
            Event::Resize => {
                if let Some(view) = &self.config {
                    view.resize()?;
                }
            }
            Event::Screen => {
                if self.ready {
                    self.desktop.show_overlay()?;
                }
                self.overlay.resize()?;
                self.refresh()?;
            }
            Event::Browser(Page::Overlay, data) => self.player(data)?,
            Event::Browser(Page::Config, data) => self.form(data)?,
            Event::Browser(Page::Instagram(id), value)
                if id == self.id && self.instagram.is_some() =>
            {
                self.resolved(value.as_str().map(str::to_owned))?;
            }
            Event::Resolved(id, url) if id == self.id && self.resolving.is_some() => {
                self.resolved(url)?
            }
            Event::Failed(Page::Instagram(id)) if id == self.id && self.instagram.is_some() => {
                self.error("Instagram indisponible")?
            }
            Event::Resolved(..)
            | Event::Browser(Page::Instagram(_), _)
            | Event::Failed(Page::Instagram(_)) => {}
            Event::Failed(Page::Config) => {
                self.config = None;
                self.desktop.hide_settings();
            }
            Event::Failed(Page::Overlay) => {
                anyhow::bail!("Le moteur WebView2 s’est arrêté. Relancez Livechat Overlay.")
            }
            Event::Message => {
                if let Some(chat) = self.bus.latest() {
                    self.show(chat)?;
                }
            }
            Event::Connection(online) => {
                self.online = Some(online);
                self.connection()?;
                if online && !self.announced {
                    self.announced = true;
                    if !self.active && self.expires.is_none() {
                        self.notice("SYSTÈME", "Overlay Livechat actif !", 5)?;
                    }
                }
            }
        }
        Ok(())
    }
}
