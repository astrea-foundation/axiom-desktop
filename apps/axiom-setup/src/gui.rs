use crate::windows::{self, Event};
use native_windows_gui as nwg;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

#[derive(Default)]
struct Ui {
    icon: nwg::Icon,
    window: nwg::Window,
    title: nwg::Label,
    detail: nwg::Label,
    progress: nwg::ProgressBar,
    action: nwg::Button,
    cancel: nwg::Button,
    licenses: nwg::Button,
    notice: nwg::Notice,
    receiver: RefCell<Option<mpsc::Receiver<Event>>>,
    cancelled: RefCell<Arc<AtomicBool>>,
    applying: Arc<AtomicBool>,
    busy: Cell<bool>,
    close_pending: Cell<bool>,
    installed: RefCell<Option<PathBuf>>,
}

impl Ui {
    fn start(&self) {
        if self.busy.replace(true) {
            return;
        }
        self.action.set_enabled(false);
        self.cancel.set_text("Cancel");
        self.progress.set_pos(0);
        self.detail.set_text("Checking the latest signed release…");
        let cancel = Arc::new(AtomicBool::new(false));
        *self.cancelled.borrow_mut() = cancel.clone();
        let applying = self.applying.clone();
        applying.store(false, Ordering::Release);
        let (sender, receiver) = mpsc::channel();
        *self.receiver.borrow_mut() = Some(receiver);
        let notice = self.notice.sender();
        std::thread::spawn(move || {
            let notify = |event| {
                let _ = sender.send(event);
                notice.notice();
            };
            let result = tokio::runtime::Runtime::new()
                .map_err(anyhow::Error::from)
                .and_then(|runtime| {
                    runtime.block_on(windows::install_latest(cancel, applying.clone(), &notify))
                });
            if let Err(error) = result {
                notify(Event::Error(format!("{error}")));
            }
            applying.store(false, Ordering::Release);
            notice.notice();
        });
    }

    /// Start the installed app, and keep Setup in front until its window appears.
    fn open(&self, path: PathBuf) {
        self.action.set_enabled(false);
        self.detail.set_text("Opening AstreaAI…");
        let (sender, receiver) = mpsc::channel();
        *self.receiver.borrow_mut() = Some(receiver);
        let notice = self.notice.sender();
        std::thread::spawn(move || {
            let _ = sender.send(match windows::open(&path) {
                Ok(()) => Event::Opened,
                Err(error) => Event::OpenFailed(format!("{error}")),
            });
            notice.notice();
        });
    }

    fn events(&self) {
        let receiver = self.receiver.borrow();
        let Some(receiver) = receiver.as_ref() else {
            return;
        };
        while let Ok(event) = receiver.try_recv() {
            match event {
                Event::Status(text) => self.detail.set_text(&text),
                Event::Progress(percent) => self.progress.set_pos(percent),
                Event::Applying => {
                    self.detail
                        .set_text("Installing AstreaAI… Please wait until installation finishes.");
                    self.cancel.set_enabled(false);
                }
                Event::Complete(path) => {
                    self.busy.set(false);
                    self.title.set_text("AstreaAI is ready");
                    self.detail.set_text(
                        "The latest AstreaAI is installed. Your conversations stay on this device.",
                    );
                    self.progress.set_pos(100);
                    *self.installed.borrow_mut() = Some(path);
                    self.action.set_text("Open AstreaAI");
                    self.action.set_enabled(true);
                    self.cancel.set_text("Close");
                    self.cancel.set_enabled(true);
                }
                Event::Error(error) => {
                    self.busy.set(false);
                    self.detail.set_text(&format!("Couldn’t finish setup. {error}\r\nYou can retry, or download the offline installer from ai.astrea.systems/downloads."));
                    self.action.set_text("Retry");
                    self.action.set_enabled(true);
                    self.cancel.set_text("Close");
                    self.cancel.set_enabled(true);
                }
                Event::Cancelled => {
                    self.busy.set(false);
                    self.cancel.set_enabled(true);
                    self.detail.set_text("Setup cancelled.");
                    self.action.set_text("Install AstreaAI");
                    self.action.set_enabled(true);
                    self.cancel.set_text("Close");
                }
                Event::Opened => nwg::stop_thread_dispatch(),
                Event::OpenFailed(error) => {
                    self.detail
                        .set_text(&format!("Couldn’t open AstreaAI. {error}"));
                    self.action.set_enabled(true);
                }
            }
        }
        if self.close_pending.get() && !self.busy.get() && !self.applying.load(Ordering::Acquire) {
            nwg::stop_thread_dispatch();
        }
    }
    fn close(&self) {
        if self.applying.load(Ordering::Acquire) {
            nwg::modal_info_message(
                &self.window.handle,
                "Installing AstreaAI",
                "Wait for installation to finish before closing setup.",
            );
        } else if self.busy.get() {
            if self.cancelled.borrow().swap(true, Ordering::AcqRel) {
                return;
            }
            self.cancel.set_enabled(false);
            self.detail.set_text("Cancelling setup…");
        } else {
            nwg::stop_thread_dispatch();
        }
    }
}

pub fn run(smoke: bool) -> anyhow::Result<()> {
    nwg::init()?;
    nwg::Font::set_global_family("Segoe UI")?;
    let mut ui = Ui::default();
    // build.rs embeds this under winresource's default identifier. The window has
    // one icon for the title bar and the larger taskbar button, and Windows shrinks
    // an icon better than it enlarges one.
    nwg::Icon::builder()
        .source_embed(Some(&nwg::EmbedResource::load(None)?))
        .source_embed_id(1)
        .size(Some((32, 32)))
        .build(&mut ui.icon)?;
    nwg::Window::builder()
        .icon(Some(&ui.icon))
        .size((520, 290))
        .center(true)
        .title("AstreaAI Setup")
        .flags(
            nwg::WindowFlags::WINDOW
                | if smoke {
                    nwg::WindowFlags::empty()
                } else {
                    nwg::WindowFlags::VISIBLE
                },
        )
        .build(&mut ui.window)?;
    nwg::Label::builder()
        .parent(&ui.window)
        .position((28, 28))
        .size((460, 35))
        .text("Install the latest AstreaAI")
        .build(&mut ui.title)?;
    nwg::Label::builder().parent(&ui.window).position((28,78)).size((460,104))
        .text("Setup downloads the latest version, verifies it and installs AstreaAI for your Windows PC. An internet connection is required.").build(&mut ui.detail)?;
    nwg::ProgressBar::builder()
        .parent(&ui.window)
        .position((28, 193))
        .size((460, 12))
        .range(0..100)
        .build(&mut ui.progress)?;
    nwg::Button::builder()
        .parent(&ui.window)
        .position((28, 228))
        .size((88, 32))
        .text("Licenses")
        .build(&mut ui.licenses)?;
    nwg::Button::builder()
        .parent(&ui.window)
        .position((274, 228))
        .size((136, 32))
        .text("Install AstreaAI")
        .focus(!smoke)
        .build(&mut ui.action)?;
    nwg::Button::builder()
        .parent(&ui.window)
        .position((420, 228))
        .size((68, 32))
        .text("Close")
        .build(&mut ui.cancel)?;
    nwg::Notice::builder()
        .parent(&ui.window)
        .build(&mut ui.notice)?;
    if smoke {
        return Ok(());
    }
    let ui = Rc::new(ui);
    let weak = Rc::downgrade(&ui);
    let handler = nwg::full_bind_event_handler(&ui.window.handle, move |event, data, handle| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        match event {
            nwg::Event::OnWindowClose => {
                if let nwg::EventData::OnWindowClose(close) = data {
                    close.close(false);
                }
                ui.close_pending.set(true);
                if ui.applying.load(Ordering::Acquire) {
                    ui.detail.set_text("Finishing installation before closing…");
                } else {
                    ui.close();
                }
            }
            nwg::Event::OnNotice if handle == ui.notice.handle => ui.events(),
            nwg::Event::OnButtonClick if handle == ui.cancel.handle => ui.close(),
            nwg::Event::OnButtonClick if handle == ui.licenses.handle => {
                if let Err(error) = windows::show_licenses() {
                    nwg::modal_error_message(
                        &ui.window.handle,
                        "Couldn’t open licenses",
                        &format!("{error}"),
                    );
                }
            }
            nwg::Event::OnButtonClick if handle == ui.action.handle => {
                let installed = ui.installed.borrow().clone();
                match installed {
                    Some(path) => ui.open(path),
                    None => ui.start(),
                }
            }
            _ => {}
        }
    });
    nwg::dispatch_thread_events();
    nwg::unbind_event_handler(&handler);
    Ok(())
}
