//! XDG accelerators use keysyms, while firmware sends physical usages.
//! For example many evdev layouts call F13 XF86Tools. Ask the compositor
//! for its map on a connection with no surfaces and no keyboard focus.
use super::Chord;
use std::{collections::BTreeMap, ffi::CString, fs::File, io::Read};
use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum,
    protocol::{wl_keyboard, wl_registry, wl_seat},
};
use xkbcommon_dl as xkb;

#[derive(Default)]
pub(super) struct Keymap(BTreeMap<u8, String>);
impl Keymap {
    pub fn current() -> Self {
        let mut map = Self::default();
        if !crate::foreground::LINUX_SESSION.inherited_socket
            && let Ok(bus) = Connection::connect_to_env()
        {
            let mut queue = bus.new_event_queue();
            bus.display().get_registry(&queue.handle(), ());
            // Registry, seat capabilities, then the keyboard map.
            for _ in 0..3 {
                if queue.roundtrip(&mut map).is_err() {
                    break;
                }
            }
        }
        map
    }
    pub fn trigger(&self, chord: Chord) -> String {
        self.0
            .get(&chord.usage)
            .cloned()
            .unwrap_or_else(|| chord.label())
    }
    fn read(&mut self, data: &std::ffi::CStr) {
        let Some(lib) = xkb::xkbcommon_option() else {
            return;
        };
        // SAFETY: data is NUL terminated and lives through compilation. XKB
        // owns the symbol slice until keymap_unref. Check both pointers and
        // the returned count before dereferencing, and release both handles.
        unsafe {
            let ctx =
                (lib.xkb_context_new)(xkb::xkb_context_flags::XKB_CONTEXT_NO_DEFAULT_INCLUDES);
            if ctx.is_null() {
                return;
            }
            let map = (lib.xkb_keymap_new_from_string)(
                ctx,
                data.as_ptr(),
                xkb::xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
                xkb::xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            );
            (lib.xkb_context_unref)(ctx);
            if map.is_null() {
                return;
            }
            for usage in 104..=115 {
                let Some(code) = crate::keycodes::code(usage) else {
                    continue;
                };
                let mut syms = std::ptr::null();
                if (lib.xkb_keymap_key_get_syms_by_level)(map, u32::from(code) + 8, 0, 0, &mut syms)
                    != 1
                    || syms.is_null()
                {
                    continue;
                }
                let mut name = [0u8; 64];
                let n = (lib.xkb_keysym_get_name)(*syms, name.as_mut_ptr().cast(), name.len());
                if let Some(name) = name
                    .get(..n as usize)
                    .and_then(|s| std::str::from_utf8(s).ok())
                    && matches!(
                        name,
                        "XF86Tools"
                            | "XF86Launch5"
                            | "XF86Launch6"
                            | "XF86Launch7"
                            | "XF86Launch8"
                            | "XF86Launch9"
                    )
                {
                    self.0.insert(usage, name.to_owned());
                }
            }
            (lib.xkb_keymap_unref)(map);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Keymap {
    fn event(
        _: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
            && interface == "wl_seat"
        {
            registry.bind::<wl_seat::WlSeat, _, _>(name, 1, q, ());
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for Keymap {
    fn event(
        _: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(c),
        } = event
            && c.contains(wl_seat::Capability::Keyboard)
        {
            seat.get_keyboard(q, ());
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for Keymap {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap {
            format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
            fd,
            size,
        } = event
            && (1..=4_194_304).contains(&size)
        {
            let mut data = vec![0; size as usize];
            if File::from(fd).read_exact(&mut data).is_ok()
                && let Ok(text) = CString::from_vec_with_nul(data)
            {
                state.read(&text);
            }
        }
    }
}
