//! Client-side input serializer for the Sunshine/GameStream control channel.
//!
//! Wire format follows Moonlight/Sunshine `input.cpp`: every packet starts with
//! a little-endian u16 packet-type, followed by the payload for that type.
//!
//! NOTE: field layouts are implemented from the public GameStream protocol
//! description and MUST be verified against `Sunshine/src/input.cpp` +
//! `Moonlight-qt` before relying on them in production.

/// Packet type IDs (Sunshine `request_type` / input enums).
pub mod pkt {
    pub const IDX_INPUT_DATA: u16 = 0x0206;
    pub const IDX_RUMBLE_DATA: u16 = 0x010b;
    pub const IDX_TERMINATION: u16 = 0x0109;
    // Input payload sub-types.
    pub const INPUT_MOUSE_MOVE_ABS: u8 = 0x01;
    pub const INPUT_MOUSE_MOVE_REL: u8 = 0x02;
    pub const INPUT_MOUSE_BUTTON: u8 = 0x03;
    pub const INPUT_KEYBOARD: u8 = 0x04;
    pub const INPUT_GAMEPAD: u8 = 0x05;
}

fn header(pkt_type: u16, payload_len: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(2 + payload_len);
    v.extend_from_slice(&pkt_type.to_le_bytes());
    v
}

/// Absolute mouse move. `x`/`y` are normalized 0..65535.
pub fn mouse_move_abs(x: u16, y: u16, buttons: u16) -> Vec<u8> {
    let mut v = header(pkt::IDX_INPUT_DATA, 7);
    v.push(pkt::INPUT_MOUSE_MOVE_ABS);
    v.extend_from_slice(&x.to_le_bytes());
    v.extend_from_slice(&y.to_le_bytes());
    v.extend_from_slice(&buttons.to_le_bytes());
    v
}

/// Relative mouse move (dx/dy in pixels, wheel in z).
pub fn mouse_move_rel(dx: i16, dy: i16, wheel: i8, buttons: u16) -> Vec<u8> {
    let mut v = header(pkt::IDX_INPUT_DATA, 9);
    v.push(pkt::INPUT_MOUSE_MOVE_REL);
    v.extend_from_slice(&dx.to_le_bytes());
    v.extend_from_slice(&dy.to_le_bytes());
    v.push(wheel as u8);
    v.extend_from_slice(&buttons.to_le_bytes());
    v
}

/// Mouse button event: `button` index, `pressed` bool.
pub fn mouse_button(button: u8, pressed: bool, x: u16, y: u16) -> Vec<u8> {
    let mut v = header(pkt::IDX_INPUT_DATA, 8);
    v.push(pkt::INPUT_MOUSE_BUTTON);
    v.push(button);
    v.push(pressed as u8);
    v.extend_from_slice(&x.to_le_bytes());
    v.extend_from_slice(&y.to_le_bytes());
    v
}

/// Keyboard event: `keycode` (platform scancode/usage), `pressed`, `mods` bitmask.
pub fn keyboard(keycode: u16, pressed: bool, mods: u8) -> Vec<u8> {
    let mut v = header(pkt::IDX_INPUT_DATA, 5);
    v.push(pkt::INPUT_KEYBOARD);
    v.extend_from_slice(&keycode.to_le_bytes());
    v.push(pressed as u8);
    v.push(mods);
    v
}

/// Gamepad state: standard mapping axes/buttons packed minimally.
pub fn gamepad(axes: &[i16; 4], buttons: u32, triggers: [u8; 2]) -> Vec<u8> {
    let mut v = header(pkt::IDX_INPUT_DATA, 1 + 8 + 4 + 2);
    v.push(pkt::INPUT_GAMEPAD);
    for a in axes {
        v.extend_from_slice(&a.to_le_bytes());
    }
    v.extend_from_slice(&buttons.to_le_bytes());
    v.extend_from_slice(&triggers);
    v
}

/// Session termination request.
pub fn termination() -> Vec<u8> {
    header(pkt::IDX_TERMINATION, 0)
}
