//! D-Bus interface compatible with GNOME Sushi.
//!
//! Nautilus (src/nautilus-previewer.c) calls:
//!   ShowFile(s uri, s window_handle, b close_if_already_visible, s activation_token)
//!   Close()
//! reads the property `Visible` (b), and listens to the signals
//!   SelectionEvent(u GtkDirectionType), NavigateTo(s), Rename(s), Trash(s).

use crate::window::PreviewWindow;
use gtk::{gio, glib};
use zbus::fdo::RequestNameReply;
use zbus::object_server::SignalEmitter;
use zbus::{fdo::RequestNameFlags, interface};

pub const BUS_NAME: &str = "org.gnome.NautilusPreviewer";
pub const OBJ_PATH: &str = "/org/gnome/NautilusPreviewer";

enum Cmd {
    Show { uri: String, close_if_visible: bool, token: String, parent: String },
    Close,
}

struct Previewer {
    tx: async_channel::Sender<Cmd>,
    visible: bool,
}

#[interface(name = "org.gnome.NautilusPreviewer2")]
impl Previewer {
    async fn show_file(
        &self,
        uri: String,
        window_handle: String,
        close_if_already_visible: bool,
        activation_token: String,
    ) {
        let _ = self
            .tx
            .send(Cmd::Show {
                uri,
                close_if_visible: close_if_already_visible,
                token: activation_token,
                parent: window_handle,
            })
            .await;
    }

    async fn close(&self) {
        let _ = self.tx.send(Cmd::Close).await;
    }

    #[zbus(property)]
    fn visible(&self) -> bool {
        self.visible
    }

    #[zbus(signal)]
    async fn selection_event(emitter: &SignalEmitter<'_>, direction: u32) -> zbus::Result<()>;
}

pub async fn serve(win: PreviewWindow) {
    if let Err(e) = serve_inner(win).await {
        eprintln!("sbircia: D-Bus: {e:#}");
        std::process::exit(1);
    }
}

async fn serve_inner(win: PreviewWindow) -> anyhow::Result<()> {
    let (tx, rx) = async_channel::unbounded();

    let conn = zbus::connection::Builder::session()?
        .serve_at(OBJ_PATH, Previewer { tx, visible: false })?
        .build()
        .await?;

    let reply = conn
        .request_name_with_flags(BUS_NAME, RequestNameFlags::ReplaceExisting | RequestNameFlags::DoNotQueue)
        .await?;
    if matches!(reply, RequestNameReply::Exists) {
        anyhow::bail!("{BUS_NAME} is owned by another program (Sushi?). Stop it: pkill -f NautilusPreviewer");
    }
    eprintln!("sbircia: listening on {BUS_NAME}");

    let iface = conn.object_server().interface::<_, Previewer>(OBJ_PATH).await?;

    // Window visibility -> property `Visible` (Nautilus uses it to toggle with the space bar).
    {
        let iface = iface.clone();
        win.connect_visible(move |visible| {
            let iface = iface.clone();
            glib::spawn_future_local(async move {
                iface.get_mut().await.visible = visible;
                let _ = iface.get().await.visible_changed(iface.signal_emitter()).await;
            });
        });
    }

    // Arrow keys -> SelectionEvent: Nautilus moves the selection and calls ShowFile again.
    {
        let iface = iface.clone();
        win.connect_navigate(move |direction| {
            let iface = iface.clone();
            glib::spawn_future_local(async move {
                let _ = Previewer::selection_event(iface.signal_emitter(), direction).await;
            });
        });
    }

    while let Ok(cmd) = rx.recv().await {
        match cmd {
            Cmd::Show { uri, close_if_visible, token, parent } => {
                if close_if_visible && win.is_visible() {
                    win.hide();
                } else {
                    win.show_file(gio::File::for_uri(&uri), Some(token), Some(parent));
                }
            }
            Cmd::Close => win.hide(),
        }
    }

    drop(conn);
    Ok(())
}
