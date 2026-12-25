//! Исходящий DnD. GPUI 0.2 принимает text/uri-list, но не публикует его.
//! Для start_drag нужны поверхность и номер нажатия с того же соединения Wayland.

use crate::file_clipboard::{PORTAL, URI_LIST, portal_transfer, write_uris};
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui::{App, Global, Modifiers, Timer, Window};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_data_device,
    wl_data_device_manager::{self, DndAction},
    wl_data_offer, wl_data_source, wl_pointer, wl_registry, wl_seat, wl_surface,
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child,
};

const BTN_LEFT: u32 = 0x110;

struct Transfer {
    source: wl_data_source::WlDataSource,
    paths: Arc<[PathBuf]>,
    modifiers: Modifiers,
    portal: Arc<OnceLock<Option<(zbus::blocking::Connection, String)>>>,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.source.destroy();
    }
}

#[derive(Default)]
struct State {
    offer: Option<wl_data_offer::WlDataOffer>,
    pointer: Option<wl_pointer::WlPointer>,
    focus: Option<u32>,
    press: Option<(u32, u32)>,
    transfer: Option<Transfer>,
}

struct DragSource {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    manager: wl_data_device_manager::WlDataDeviceManager,
    seat: wl_seat::WlSeat,
    device: wl_data_device::WlDataDevice,
}

impl Global for DragSource {}

impl Drop for DragSource {
    fn drop(&mut self) {
        self.state.transfer.take();
        if let Some(pointer) = self.state.pointer.take() {
            pointer.release();
        }
        self.device.release();
        self.seat.release();
        let _ = self.conn.flush();
    }
}

pub(in crate::ui) fn init(window: &Window, cx: &mut App) {
    if cx.has_global::<DragSource>() {
        return;
    }
    let Ok(handle) = window.display_handle() else {
        return;
    };
    let RawDisplayHandle::Wayland(raw) = handle.as_raw() else {
        return;
    };
    // GPUI владеет дисплеем до завершения приложения. Гостевую очередь уничтожаем
    // в on_app_quit до закрытия дисплея. Она не читает сокет в цикле GPUI.
    let backend = unsafe { Backend::from_foreign_display(raw.display.as_ptr().cast()) };
    let conn = Connection::from_backend(backend);
    let Ok((globals, mut queue)) = registry_queue_init::<State>(&conn) else {
        return;
    };
    let qh = queue.handle();
    let Ok(seat) = globals.bind(&qh, 5..=5, ()) else {
        return;
    };
    let Ok(manager) =
        globals.bind::<wl_data_device_manager::WlDataDeviceManager, _, _>(&qh, 3..=3, ())
    else {
        return;
    };
    let device = manager.get_data_device(&seat, &qh, ());
    let mut state = State::default();
    if queue.roundtrip(&mut state).is_err() {
        return;
    }
    let _ = conn.flush();
    cx.set_global(DragSource {
        conn,
        queue,
        state,
        manager,
        device,
        seat,
    });
    cx.on_app_quit(|cx| {
        cx.remove_global::<DragSource>();
        async {}
    })
    .detach();
}

pub(in crate::ui) fn pump(cx: &mut App) {
    if cx.has_global::<DragSource>() {
        let drag = cx.global_mut::<DragSource>();
        let _ = drag.queue.dispatch_pending(&mut drag.state);
    }
}

pub(in crate::ui) fn modifiers_changed(
    event: &gpui::ModifiersChangedEvent,
    _: &mut Window,
    cx: &mut App,
) {
    if cx.has_global::<DragSource>()
        && let Some(transfer) = &mut cx.global_mut::<DragSource>().state.transfer
    {
        transfer.modifiers = event.modifiers;
    }
}

pub(super) fn local_modifiers(paths: &[PathBuf], cx: &App) -> Option<Modifiers> {
    let transfer = cx.try_global::<DragSource>()?.state.transfer.as_ref()?;
    (transfer.paths.as_ref() == paths).then_some(transfer.modifiers)
}

pub(super) fn start(paths: Arc<[PathBuf]>, window: &mut Window, cx: &mut App) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Wayland(raw) = handle.as_raw() else {
        return;
    };
    pump(cx);
    if !cx.has_global::<DragSource>() {
        return;
    }
    let drag = cx.global_mut::<DragSource>();
    let Some((origin, serial)) = drag.state.press.take() else {
        return;
    };
    // Дескриптор поверхности заимствован только на время отправки запроса.
    let Ok(id) = (unsafe {
        ObjectId::from_ptr(
            wl_surface::WlSurface::interface(),
            raw.surface.as_ptr().cast(),
        )
    }) else {
        return;
    };
    if id.protocol_id() != origin {
        return;
    }
    let Ok(surface) = wl_surface::WlSurface::from_id(&drag.conn, id) else {
        return;
    };
    let qh = drag.queue.handle();
    let source = drag.manager.create_data_source(&qh, ());
    source.offer(URI_LIST.into());
    source.offer(PORTAL.into());
    // Внешний получатель не должен удалять исходные файлы. Перенос между своими
    // окнами выполняет ровно один раз файловый менеджер на стороне назначения.
    source.set_actions(DndAction::Copy);
    drag.device
        .start_drag(Some(&source), &surface, None, serial);
    let source_id = source.id();
    drag.state.transfer = Some(Transfer {
        portal: Arc::default(),
        source,
        paths,
        modifiers: window.modifiers(),
    });
    let _ = drag.conn.flush();
    cx.stop_active_drag(window);
    // При уходе указателя из окна обычных событий мыши уже не будет.
    cx.spawn(async move |cx| {
        loop {
            Timer::after(Duration::from_millis(8)).await;
            if !cx
                .update(|cx| {
                    pump(cx);
                    cx.try_global::<DragSource>()
                        .and_then(|s| s.state.transfer.as_ref())
                        .is_some_and(|t| t.source.id() == source_id)
                })
                .unwrap_or(false)
            {
                break;
            }
        }
    })
    .detach();
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) {
                state
                    .pointer
                    .get_or_insert_with(|| seat.get_pointer(qh, ()));
            } else if let Some(pointer) = state.pointer.take() {
                pointer.release();
                state.press = None;
                state.focus = None;
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { surface, .. } => {
                state.focus = Some(surface.id().protocol_id())
            }
            wl_pointer::Event::Leave { .. } => {
                state.focus = None;
                state.press = None;
            }
            wl_pointer::Event::Button {
                button: BTN_LEFT,
                serial,
                state: button_state,
                ..
            } => {
                state.press = match button_state {
                    WEnum::Value(wl_pointer::ButtonState::Pressed) => {
                        state.focus.map(|id| (id, serial))
                    }
                    _ => None,
                };
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for State {
    fn event(
        state: &mut Self,
        source: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(transfer) = &state.transfer else {
            return;
        };
        if transfer.source != *source {
            return;
        }
        match event {
            wl_data_source::Event::Send { mime_type, fd } if mime_type == URI_LIST => {
                let paths = transfer.paths.clone();
                // Получатель может читать медленно, особенно для большого выделения.
                std::thread::spawn(move || {
                    let _ = write_uris(std::io::BufWriter::new(File::from(fd)), &paths);
                });
            }
            wl_data_source::Event::Send { mime_type, fd } if mime_type == PORTAL => {
                let paths = transfer.paths.clone();
                let portal = transfer.portal.clone();
                // Дескрипторы для Flatpak открываем только по запросу получателя.
                std::thread::spawn(move || {
                    if let Some((_, key)) = portal.get_or_init(|| portal_transfer(&paths).ok()) {
                        let _ = File::from(fd).write_all(key.as_bytes());
                    }
                });
            }
            wl_data_source::Event::Cancelled | wl_data_source::Event::DndFinished => {
                state.transfer = None;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Предложение для второй очереди нельзя уничтожать до завершения
        // жеста: некоторые композиторы в этом случае отменяют и передачу GPUI.
        match event {
            wl_data_device::Event::Enter { id, .. } => state.offer = id,
            wl_data_device::Event::Selection { id: Some(offer) } => offer.destroy(),
            wl_data_device::Event::Leave | wl_data_device::Event::Drop => {
                if let Some(offer) = state.offer.take() {
                    offer.destroy();
                }
            }
            _ => {}
        }
    }
    event_created_child!(State, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

delegate_noop!(State: ignore wl_data_offer::WlDataOffer);
delegate_noop!(State: ignore wl_data_device_manager::WlDataDeviceManager);
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
