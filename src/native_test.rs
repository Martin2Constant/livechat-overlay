use super::*;
use std::sync::mpsc;
use webview2_com::{
    CapturePreviewCompletedHandler, ExecuteScriptCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, wait_with_pump,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::Com::*,
        UI::{HiDpi::*, Shell::SHCreateStreamOnFileW, WindowsAndMessaging::*},
    },
    core::{HSTRING, Interface, w},
};

fn eval(view: &View, script: &str) -> Result<Value> {
    let (tx, rx) = mpsc::channel();
    unsafe {
        view.core.ExecuteScript(
            &HSTRING::from(script),
            &ExecuteScriptCompletedHandler::create(Box::new(move |hr, json| {
                let _ = tx.send(hr.map(|_| json));
                Ok(())
            })),
        )?;
    }
    Ok(serde_json::from_str(&wait_with_pump(rx)??)?)
}

fn until(
    app: &mut App,
    events: &mpsc::Receiver<Event>,
    condition: impl Fn(&App) -> bool,
) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(8);
    loop {
        while let Ok(event) = events.try_recv() {
            app.handle(event)?;
        }
        app.tick()?;
        if condition(app) {
            return Ok(());
        }
        anyhow::ensure!(
            Instant::now() < end,
            "Délai dépassé, état DOM {:?}",
            eval(
                &app.overlay,
                "[location.href,document.body.innerText, typeof widget]"
            )
        );
        crate::pump(Some(Instant::now() + Duration::from_millis(25)))?;
    }
}

fn pixel(x: i32, y: i32) -> u32 {
    unsafe {
        let dc = GetDC(None);
        let color = GetPixel(dc, x, y);
        ReleaseDC(None, dc);
        color.0
    }
}

fn capture(view: &View, file: &str) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    unsafe {
        let out = SHCreateStreamOnFileW(
            &HSTRING::from(file),
            (STGM_WRITE | STGM_CREATE | STGM_SHARE_EXCLUSIVE).0,
        )?;
        view.core.CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &out,
            &CapturePreviewCompletedHandler::create(Box::new(move |hr| {
                let _ = tx.send(hr);
                Ok(())
            })),
        )?;
        wait_with_pump(rx)??;
    }
    Ok(())
}

#[test]
#[ignore = "Bureau Windows interactif et WebView2"]
fn desktop_smoke() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let (bus, rx) = Bus::new();
    let dir = PathBuf::from("target").canonicalize()?.join("test-profile");
    let path = dir.join("settings.json");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(&path, "{}")?;
    let mut app = App::new(bus, path.clone(), dir.join("cache"), true)?;
    // Une mire opaque sous la vue permet de vérifier transparence et clics sans capturer le bureau.
    let marker = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("STATIC"),
            None,
            WS_POPUP | WS_VISIBLE | WINDOW_STYLE(6 | 0x100),
            30,
            30,
            50,
            50,
            None,
            None,
            None,
            None,
        )?
    };
    until(&mut app, &rx, |a| a.ready).context("Démarrage")?;
    until(&mut app, &rx, |_| pixel(50, 50) == 0xffffff).context("Fond transparent")?;
    eval(
        &app.overlay,
        "document.body.append(document.createElement('div')); document.body.lastChild.style.cssText='position:absolute;width:60px;height:60px;background:red'",
    )?;
    until(&mut app, &rx, |_| {
        pixel(50, 50) & 0xFF > 200 && (pixel(50, 50) >> 8) & 255 < 50
    })
    .with_context(|| format!("Rendu WebView2 visible, couleur {:x}", pixel(50, 50)))?;
    assert_eq!(unsafe { WindowFromPoint(POINT { x: 50, y: 50 }) }, marker);
    eval(&app.overlay, "document.body.lastChild.remove()")?;
    until(&mut app, &rx, |_| pixel(50, 50) == 0xffffff).context("Retour à la transparence")?;
    unsafe {
        DestroyWindow(marker)?;
    }
    app.action(Action::Settings)?;
    until(&mut app, &rx, |a| {
        eval(a.config.as_ref().unwrap(), "!byId('controls').disabled").unwrap() == true
    })
    .context("Formulaire")?;
    let form = |a: &App, script: &str| eval(a.config.as_ref().unwrap(), script);
    let bounds = form(
        &app,
        "[innerWidth,innerHeight,document.documentElement.scrollHeight]",
    )?;
    println!("Configuration {bounds}");
    capture(
        app.config.as_ref().unwrap(),
        "target/test-profile/configuration.png",
    )?;
    assert!(bounds[1].as_i64().unwrap() < 720 || bounds[2].as_i64() <= bounds[1].as_i64());
    form(
        &app,
        r#"
        for (const [field, value] of [['volume',37],['scale',95]]) {
            byId(field).value=value; byId(field).dispatchEvent(new Event('input'));
        }
        byId('youtube-format').value='portrait'; byId('youtube-format').dispatchEvent(new Event('change'));
        document.querySelector('[data-position="2"]').click();
    "#,
    )?;
    until(&mut app, &rx, |a| {
        a.settings.position_index == 2 && a.save_at.is_none()
    })
    .context("Sauvegarde")?;
    let settings = Settings::load(&path)?;
    assert_eq!(
        (
            settings.volume,
            settings.scale,
            settings.position_index,
            settings.youtube_format
        ),
        (0.37, 0.95, 2, Format::Portrait)
    );
    app.action(Action::Louder)?;
    until(&mut app, &rx, |a| {
        form(a, "byId('volume').value").unwrap() == "47"
    })?;
    form(&app, "byId('preview').click()")?;
    until(&mut app, &rx, |a| {
        eval(&a.overlay, "byId('name').textContent").unwrap() == "APERÇU · LIVECHAT"
    })?;
    assert!(!unsafe { IsWindowVisible(app.desktop.stop) }.as_bool());
    app.handle(Event::Connection(true))?;
    assert_eq!(
        eval(&app.overlay, "byId('name').textContent")?,
        "APERÇU · LIVECHAT"
    );
    form(&app, "byId('reset').click()")?;
    until(&mut app, &rx, |a| a.settings == Settings::default())?;
    unsafe {
        SendMessageW(app.desktop.config, WM_CLOSE, None, None);
    }
    assert!(!unsafe { IsWindowVisible(app.desktop.config) }.as_bool());

    app.bus.receive(socket::Event::Message(
        r#"{"type":"play_media","text":"<b>texte</b>","author":"Alice"}"#.into(),
    ));
    until(&mut app, &rx, |a| {
        unsafe { IsWindowVisible(a.desktop.stop) }.as_bool()
    })?;
    assert_eq!(
        eval(&app.overlay, "byId('text').innerHTML")?,
        "&lt;b&gt;texte&lt;/b&gt;"
    );
    for corner in [CORNERS[1], CORNERS[2], CORNERS[3], CORNERS[0]] {
        app.action(Action::Position)?;
        until(&mut app, &rx, |a| {
            let xy = eval(&a.overlay, "((r) => [(r.right+8)*devicePixelRatio,(r.top+r.height/2-16)*devicePixelRatio, widget.style.getPropertyValue('--corner')])(author.getBoundingClientRect())").unwrap();
            let mut r = RECT::default();
            unsafe { GetWindowRect(a.desktop.stop,&mut r).unwrap(); }
            let center = POINT { x:(r.left+r.right)/2, y:(r.top+r.bottom)/2 };
            xy[2] == corner && (xy[0].as_f64().unwrap()-f64::from(r.left)).abs()<=1.
                && (xy[1].as_f64().unwrap()-f64::from(r.top)).abs()<=1.
                && unsafe { WindowFromPoint(center) } == a.desktop.stop
        }).context("Alignement de la croix")?;
    }
    unsafe {
        SendMessageW(app.desktop.stop, WM_LBUTTONUP, None, None);
    }
    until(&mut app, &rx, |a| {
        !a.active && eval(&a.overlay, "widget.hidden").unwrap() == true
    })?;
    assert!(!unsafe { IsWindowVisible(app.desktop.stop) }.as_bool());
    let old = app.id;
    app.show(media::parse(r#"{"type":"play_media","url":"Bonjour","text":"les amis"}"#).unwrap())?;
    app.player(json!({"event":"ended","id":old}))?;
    app.handle(Event::Resolved(old, None))?;
    assert!(app.active);
    until(&mut app, &rx, |a| {
        eval(&a.overlay, "byId('text').textContent").unwrap() == "Bonjour les amis"
    })?;
    app.expires = Some(Instant::now());
    app.tick()?;
    assert!(!app.active);
    app.show(Chat {
        author: "Test".into(),
        text: String::new(),
        avatar: None,
        media: Some(Media::Image(format!("{}fixture.png", webview::ORIGIN))),
    })?;
    until(&mut app, &rx, |a| !a.loading && a.active).context("Image")?;
    assert_eq!(eval(&app.overlay, "media.firstChild.naturalWidth")?, 256);
    youtube(&mut app, &rx)?;
    app.flush()?;
    Ok(())
}

fn youtube(app: &mut App, events: &mpsc::Receiver<Event>) -> Result<()> {
    eval(
        &app.overlay,
        r#"
        window.YT = {
            PlayerState:{ PLAYING:1, PAUSED:2, BUFFERING:3, ENDED:0 },
            Player:class {
                constructor(mount,options) {
                    this.frame=document.createElement('iframe');
                    mount.replaceWith(this.frame);
                    this.options=options;
                    window.last=this;
                    queueMicrotask(()=> options.events.onReady({ target:this }));
                }
                getOptions(){ return ['captions']; }
                unloadModule(){ this.unloaded=true; }
                setVolume(v){ this.volume=v; }
                getIframe(){ return this.frame; }
                playVideo(){ this.options.events.onStateChange({ data:1 }); }
                destroy(){ this.destroyed=true; }
            }
        }"#,
    )?;
    app.change(Change::Scale(0.3))?;
    app.show(
        media::parse(
            r#"{"type":"play_media","url":"https://youtube.com/shorts/M7lc1UVf-VE?t=90"}"#,
        )
        .unwrap(),
    )?;
    until(app, events, |a| a.active && a.expires.is_none()).context("Shorts")?;
    assert_eq!(
        eval(
            &app.overlay,
            "[last.options.host,last.options.playerVars.start,last.volume,last.unloaded]"
        )?,
        json!(["https://www.youtube-nocookie.com", 90, 100, true])
    );
    let size = "Object.values(last.frame.getBoundingClientRect().toJSON()).slice(2,4)";
    let portrait = eval(&app.overlay, size)?;
    println!("Shorts {portrait}");
    assert!(portrait[0].as_f64().unwrap() >= 200. && portrait[0].as_f64() < portrait[1].as_f64());
    app.action(Action::Quieter)?;
    app.change(Change::Format(Format::Landscape))?;
    until(app, events, |a| {
        eval(
            &a.overlay,
            "last.volume===90 && last.frame.offsetWidth>last.frame.offsetHeight",
        )
        .unwrap()
            == true
    })?;
    assert_eq!(eval(&app.overlay, "last===player")?, true);
    eval(&app.overlay, "last.options.events.onError({data:101})")?;
    until(app, events, |a| {
        eval(
            &a.overlay,
            "last.destroyed && byId('text').textContent.includes('101')",
        )
        .unwrap()
            == true
    })?;
    app.notice("Test", "Nouveau", 10)?;
    eval(&app.overlay, "last.options.events.onStateChange({data:0})")?;
    until(app, events, |a| {
        eval(&a.overlay, "byId('text').textContent").unwrap() == "Nouveau"
    })?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Accès public à Twitter/X et WebView2"]
async fn twitter_playback() -> Result<()> {
    let twitter = std::env::var("TWITTER_URL")
        .unwrap_or_else(|_| "https://x.com/LucAuffret/status/2107547212154626398".into());
    web_playback(&twitter)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Accès public à TikTok, TikWM et WebView2"]
async fn tiktok_playback() -> Result<()> {
    let url = std::env::var("TIKTOK_URL").unwrap_or_else(|_| {
        "https://www.tiktok.com/@zacksjerryrig/video/6828268207359413509".into()
    });
    web_playback(&url)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Accès public à Instagram et WebView2"]
async fn instagram_playback() -> Result<()> {
    let url = std::env::var("INSTAGRAM_URL")
        .unwrap_or_else(|_| "https://www.instagram.com/reel/DeSNhtdDMtm/".into());
    web_playback(&url)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Accès public à YouTube et WebView2"]
async fn youtube_playback() -> Result<()> {
    let url = std::env::var("YOUTUBE_URL")
        .unwrap_or_else(|_| "https://www.youtube.com/watch?v=M7lc1UVf-VE".into());
    web_playback(&url)
}

fn web_playback(url: &str) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let (bus, rx) = Bus::new();
    let dir = PathBuf::from("target").canonicalize()?.join("test-web");
    let mut app = App::new(bus, dir.join("settings.json"), dir.join("cache"), true)?;
    app.settings = Settings::default();
    unsafe {
        app.overlay
            .core
            .cast::<ICoreWebView2_8>()?
            .SetIsMuted(true)?;
        SetLayeredWindowAttributes(app.desktop.overlay, COLORREF(0), 0, LWA_ALPHA)?;
    }
    until(&mut app, &rx, |a| a.ready)?;
    let raw = json!({"type":"play_media","url":url,"author":"Test"}).to_string();
    let chat = media::parse(&raw).unwrap();
    let playing = if matches!(chat.media, Some(Media::YouTube { .. })) {
        "player?.getPlayerState?.() === 1 && player.getCurrentTime() > 0.3 && new URL(player.getIframe().src).hostname === 'www.youtube-nocookie.com'"
    } else {
        "((v)=>!!v && !v.paused && v.videoWidth > 0 && v.currentTime > 0.3)(media.querySelector('video'))"
    };
    app.show(chat)?;
    let end = Instant::now() + Duration::from_secs(52);
    while Instant::now() < end && app.active {
        for event in rx.try_iter() {
            if matches!(event, Event::Browser(Page::Overlay, ref e) if e["event"]=="bounds") {
                continue;
            }
            app.handle(event)?;
        }
        app.tick()?;
        if !app.loading && app.active && eval(&app.overlay, playing)? == true {
            let clock =
                "player ? player.getCurrentTime() : media.querySelector('video')?.currentTime";
            let first = eval(&app.overlay, clock)?
                .as_f64()
                .context("Temps de lecture indisponible")?;
            app.action(Action::Quieter)?;
            until(&mut app, &rx, |a| {
                eval(
                    &a.overlay,
                    "player ? player.getVolume()===90 : media.querySelector('video')?.volume===0.9",
                )
                .unwrap()
                    == true
            })?;
            until(&mut app, &rx, |a| {
                eval(&a.overlay, clock)
                    .unwrap()
                    .as_f64()
                    .is_some_and(|t| t > first + 0.5)
            })
            .context("La lecture doit continuer après le changement de volume")?;
            println!("Lecture confirmée, volume 90 %, vidéo en progression");
            return app.stop();
        }
        crate::pump(Some(Instant::now() + Duration::from_millis(100)))?;
    }
    anyhow::bail!(
        "Échec de lecture {}",
        eval(&app.overlay, "byId('text').textContent")?
    )
}
