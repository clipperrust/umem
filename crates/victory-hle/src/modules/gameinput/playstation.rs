//! Standard Sony gamepad input reports. Offsets are relative to the first stick.
use super::*;

#[derive(Clone, Copy)]
enum Model {
    DualShock4,
    DualSense,
}

fn decode(model: Model, packet: &[u8]) -> Option<PadState> {
    let (&id, payload) = packet.split_first()?;
    let (data, buttons, triggers) = match (model, id) {
        (Model::DualShock4, 1) => (payload, 4, 7),
        (Model::DualShock4, 0x11) => (payload.get(2..)?, 4, 7),
        (Model::DualSense, 1) if matches!(packet.len(), 10 | 78) => (payload, 4, 7),
        (Model::DualSense, 1) if packet.len() == 64 => (payload, 7, 4),
        (Model::DualSense, 0x31) => (payload.get(1..)?, 7, 4),
        _ => return None,
    };
    let face = *data.get(buttons)?;
    let sides = *data.get(buttons + 1)?;
    let hat = [
        UP,
        UP | RIGHT,
        RIGHT,
        RIGHT | DOWN,
        DOWN,
        DOWN | LEFT,
        LEFT,
        LEFT | UP,
    ];
    let mut pressed = hat.get(usize::from(face & 15)).copied().unwrap_or(0);
    for (i, bit) in [X, A, B, Y].into_iter().enumerate() {
        if face & (16 << i) != 0 {
            pressed |= bit;
        }
    }
    for (mask, bit) in [
        (1, LEFT_SHOULDER),
        (2, RIGHT_SHOULDER),
        (16, VIEW),
        (32, MENU),
        (64, LEFT_STICK),
        (128, RIGHT_STICK),
    ] {
        if sides & mask != 0 {
            pressed |= bit;
        }
    }
    let axis = |v: u8| {
        let n = f32::from(v) - 128.0;
        n / if n < 0.0 { 128.0 } else { 127.0 }
    };
    Some(PadState {
        buttons: pressed,
        left_trigger: f32::from(*data.get(triggers)?) / 255.0,
        right_trigger: f32::from(*data.get(triggers + 1)?) / 255.0,
        left_x: axis(data[0]),
        left_y: -axis(data[1]),
        right_x: axis(data[2]),
        right_y: -axis(data[3]),
    })
}

#[cfg(windows)]
pub(in crate::modules) mod native {
    use super::*;
    use windows_sys::Win32::{Foundation::HWND, UI::Input::*};

    #[derive(Clone, Copy)]
    struct Controller {
        handle: usize,
        model: Model,
        state: PadState,
    }
    static SLOTS: Mutex<[Option<Controller>; 4]> = Mutex::new([None; 4]);

    pub(in crate::modules) fn register(hwnd: HWND) {
        let device = RAWINPUTDEVICE {
            usUsagePage: 1,
            usUsage: 5,
            dwFlags: RIDEV_DEVNOTIFY | RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        };
        // SAFETY: one initialized registration for the newly created window.
        if unsafe { RegisterRawInputDevices(&device, 1, size_of_val(&device) as u32) } == 0 {
            tracing::warn!("could not register PlayStation controller input");
        }
    }

    fn model(handle: usize) -> Option<Model> {
        let mut size = size_of::<RID_DEVICE_INFO>() as u32;
        let mut info = RID_DEVICE_INFO {
            cbSize: size,
            ..Default::default()
        };
        // SAFETY: the buffer and its size match RIDI_DEVICEINFO.
        if unsafe {
            GetRawInputDeviceInfoW(
                handle as _,
                RIDI_DEVICEINFO,
                (&raw mut info).cast(),
                &mut size,
            )
        } == u32::MAX
            || info.dwType != RIM_TYPEHID
        {
            return None;
        }
        // SAFETY: dwType above selects the HID union member.
        let hid = unsafe { info.Anonymous.hid };
        match (
            hid.dwVendorId,
            hid.dwProductId,
            hid.usUsagePage,
            hid.usUsage,
        ) {
            (0x054c, 0x05c4 | 0x09cc, 1, 5) => Some(Model::DualShock4),
            (0x054c, 0x0ce6 | 0x0df2, 1, 5) => Some(Model::DualSense),
            _ => None,
        }
    }

    pub(in crate::modules::gameinput) fn pad(slot: usize) -> Option<PadState> {
        lock(&SLOTS)[slot].map(|c| c.state)
    }

    pub(in crate::modules) fn remove(handle: usize) {
        for slot in lock(&SLOTS).iter_mut() {
            if slot.is_some_and(|c| c.handle == handle) {
                *slot = None;
            }
        }
    }

    pub(in crate::modules) fn input(message: isize) {
        // A complete Sony report fits in 78 bytes. Allow batched reports and
        // keep storage aligned for the native header.
        let mut storage = [0usize; 256];
        let mut size = size_of_val(&storage) as u32;
        // SAFETY: the system writes at most size bytes into aligned storage.
        let read = unsafe {
            GetRawInputData(
                message as _,
                RID_INPUT,
                storage.as_mut_ptr().cast(),
                &mut size,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        } as usize;
        let header = size_of::<RAWINPUTHEADER>();
        if read < header + 8 || read > size_of_val(&storage) {
            return;
        }
        // SAFETY: the complete header fits and storage has pointer alignment.
        let raw = unsafe { storage.as_ptr().cast::<RAWINPUTHEADER>().read() };
        if raw.dwType != RIM_TYPEHID {
            return;
        }
        // SAFETY: read is bounded by the storage size above.
        let bytes = unsafe { std::slice::from_raw_parts(storage.as_ptr().cast::<u8>(), read) };
        let (meta, payload) = bytes[header..].split_at(8);
        let width = u32::from_le_bytes(meta[..4].try_into().unwrap()) as usize;
        let count = u32::from_le_bytes(meta[4..].try_into().unwrap()) as usize;
        if width == 0 || count == 0 || count > payload.len() / width {
            return;
        }
        let handle = raw.hDevice as usize;
        let mut slots = lock(&SLOTS);
        let existing = slots
            .iter()
            .position(|c| c.is_some_and(|c| c.handle == handle));
        let Some(index) = existing.or_else(|| slots.iter().position(Option::is_none)) else {
            return;
        };
        let Some(model) = slots[index].map(|c| c.model).or_else(|| model(handle)) else {
            return;
        };
        if let Some(state) = payload[..count * width]
            .rchunks_exact(width)
            .find_map(|p| decode(model, p))
        {
            slots[index] = Some(Controller {
                handle,
                model,
                state,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_map_each_control_on_both_transports() {
        for (model, id, length, start, face, trigger) in [
            (Model::DualShock4, 1, 64, 1, 4, 7),
            (Model::DualShock4, 0x11, 78, 3, 4, 7),
            (Model::DualSense, 1, 10, 1, 4, 7),
            (Model::DualSense, 1, 78, 1, 4, 7),
            (Model::DualSense, 1, 64, 1, 7, 4),
            (Model::DualSense, 0x31, 78, 2, 7, 4),
        ] {
            let mut report = vec![0; length];
            report[0] = id;
            report[start..start + 4].copy_from_slice(&[0, 255, 255, 0]);
            report[start + trigger..start + trigger + 2].copy_from_slice(&[128, 255]);
            for (field, value, expected) in [
                (face, 8, 0),
                (face, 0x18, X),
                (face, 0x28, A),
                (face, 0x48, B),
                (face, 0x88, Y),
                (face, 0, UP),
                (face, 1, UP | RIGHT),
                (face, 2, RIGHT),
                (face, 3, DOWN | RIGHT),
                (face, 4, DOWN),
                (face, 5, DOWN | LEFT),
                (face, 6, LEFT),
                (face, 7, UP | LEFT),
                (face + 1, 1, LEFT_SHOULDER),
                (face + 1, 2, RIGHT_SHOULDER),
                (face + 1, 16, VIEW),
                (face + 1, 32, MENU),
                (face + 1, 64, LEFT_STICK),
                (face + 1, 128, RIGHT_STICK),
            ] {
                report[start + face] = 8;
                report[start + field] = value;
                let pad = decode(model, &report).unwrap();
                assert_eq!(pad.buttons, expected);
                assert_eq!(
                    [pad.left_x, pad.left_y, pad.right_x, pad.right_y],
                    [-1., -1., 1., 1.]
                );
                assert_eq!([pad.left_trigger, pad.right_trigger], [128. / 255., 1.]);
            }
            assert!(decode(model, &report[..3]).is_none());
        }
    }
}
