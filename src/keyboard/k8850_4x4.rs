use anyhow::{bail, ensure, Result};
use clap::Parser;
use log::debug;

use crate::keyboard::{
    send_message, Accord, KeyboardEvent, Modifier, MouseButton, MouseButtons, MouseModifier,
};

use super::{Key, Keyboard, Macro, MouseAction, MouseEvent};

const NUM_LED_KEYS: usize = 16;
const NUM_LED_LAYERS: u8 = 3;
const LED_CONFIG_SIZE: usize = 1 + NUM_LED_KEYS * 3;
const LED_PACKET_SIZE: usize = 65;
const LED_SAVE_COMMAND: [u8; 5] = [0x03, 0xfc, 0xfc, 0x04, 0x00];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedMode {
    Off,
    Static,
    Reactive,
    Ripple,
    Rainbow,
}

impl LedMode {
    fn code(self) -> u8 {
        match self {
            Self::Off | Self::Static => 1,
            Self::Reactive => 2,
            Self::Ripple => 3,
            Self::Rainbow => 4,
        }
    }

    fn is_off(self) -> bool {
        self == Self::Off
    }
}

fn parse_led_mode(s: &str) -> std::result::Result<LedMode, String> {
    match s.to_ascii_lowercase().as_str() {
        "off" => Ok(LedMode::Off),
        "1" | "static" => Ok(LedMode::Static),
        "2" | "reactive" => Ok(LedMode::Reactive),
        "3" | "ripple" => Ok(LedMode::Ripple),
        "4" | "rainbow" => Ok(LedMode::Rainbow),
        "0" => Err("LED mode 0 freezes the LED renderer; use 'off' or 'static'".to_string()),
        "5" => Err("LED mode 5 is unsafe; use 1-4".to_string()),
        _ => Err(
            "invalid LED mode: use off, static, reactive, ripple, rainbow, or 1-4".to_string(),
        ),
    }
}

#[derive(Parser, Debug)]
struct LedArgs {
    /// Layer to set the LED (0-based)
    layer: u8,

    /// LED mode: off, static, reactive, ripple, rainbow, or 1-4
    #[arg(value_parser = parse_led_mode)]
    mode: LedMode,

    /// RGB colors: one RRGGBB for all keys, or 16 RRGGBB values
    #[arg(value_parser = parse_rgb)]
    colors: Vec<[u8; 3]>,
}

fn parse_rgb(s: &str) -> std::result::Result<[u8; 3], String> {
    let s = s.strip_prefix('#').unwrap_or(s);
    if s.len() != 6 || !s.is_ascii() {
        return Err("color must be 6 hexadecimal digits (RRGGBB)".to_string());
    }

    let parse_channel = |range: std::ops::Range<usize>| {
        u8::from_str_radix(&s[range], 16)
            .map_err(|_| "color must be 6 hexadecimal digits (RRGGBB)".to_string())
    };

    Ok([
        parse_channel(0..2)?,
        parse_channel(2..4)?,
        parse_channel(4..6)?,
    ])
}

fn parse_led_config(args: &[String]) -> Result<(u8, [u8; LED_CONFIG_SIZE])> {
    let led_args = LedArgs::try_parse_from(args)?;

    ensure!(led_args.layer < NUM_LED_LAYERS, "Layer must be 0-2");

    let colors: [[u8; 3]; NUM_LED_KEYS] = if led_args.mode.is_off() {
        [[0, 0, 0]; NUM_LED_KEYS]
    } else {
        match led_args.colors.as_slice() {
            [] => [[0, 0, 0]; NUM_LED_KEYS],
            [color] => [*color; NUM_LED_KEYS],
            colors if colors.len() == NUM_LED_KEYS => {
                let mut result = [[0, 0, 0]; NUM_LED_KEYS];
                result.copy_from_slice(colors);
                result
            }
            colors => bail!(
                "expected 1 or {} RGB colors, got {}",
                NUM_LED_KEYS,
                colors.len()
            ),
        }
    };

    let mut config = [0u8; LED_CONFIG_SIZE];
    config[0] = led_args.mode.code();
    for (index, color) in colors.iter().enumerate() {
        let offset = 1 + index * 3;
        config[offset..offset + 3].copy_from_slice(color);
    }

    Ok((led_args.layer, config))
}

fn led_packet(layer: u8, config: &[u8; LED_CONFIG_SIZE]) -> [u8; LED_PACKET_SIZE] {
    let mut msg = [0u8; LED_PACKET_SIZE];
    // Report ID, LED command, layer, then mode + 48 color bytes.
    msg[0] = 0x03;
    msg[1] = 0xfe;
    msg[2] = 0xb0;
    msg[3] = layer;
    msg[4..4 + LED_CONFIG_SIZE].copy_from_slice(config);
    msg
}

pub struct Keyboard8850_4x4;

fn get_modifier_code(modifier: &Modifier) -> u8 {
    match modifier {
        Modifier::Ctrl => 0xf1,
        Modifier::Shift => 0xf2,
        Modifier::Alt => 0xf3,
        Modifier::Win => 0xf4,
        Modifier::RightCtrl => 0xf5,
        Modifier::RightShift => 0xf6,
        Modifier::RightAlt => 0xf7,
        Modifier::RightWin => 0xf8,
    }
}

fn get_mouse_modifier_code(modifier: &MouseModifier) -> u8 {
    match modifier {
        MouseModifier::Ctrl => 0xf1,
        MouseModifier::Shift => 0xf2,
        MouseModifier::Alt => 0xf3,
    }
}

impl Keyboard for Keyboard8850_4x4 {
    fn bind_key(&self, layer: u8, key: Key, expansion: &Macro, output: &mut Vec<u8>) -> Result<()> {
        ensure!(layer <= 15, "invalid layer index");

        debug!("bind {} on layer {} to {}", key, layer, expansion);

        let mut msg = vec![
            0x03,
            0xfd,
            // key.to_key_id(16)?,
            self.to_key_id(key)?,
            layer + 1,
            expansion.kind(),
        ];

        match expansion {
            Macro::Keyboard(KeyboardEvent(_, presses)) => {
                let mut key_sequence = vec![];

                for Accord { modifiers, code } in presses.iter() {
                    for modifier in modifiers.iter() {
                        key_sequence.push([0u8, 0u8, get_modifier_code(&modifier)]);
                    }
                    if let Some(code) = code {
                        key_sequence.push([0u8, 0u8, code.value()]);
                    }
                }

                ensure!(key_sequence.len() <= 18, "macro sequence is too long");

                msg.extend_from_slice(&[0, key_sequence.len() as u8]);

                for key in key_sequence {
                    msg.extend_from_slice(&key);
                }
            }
            Macro::Media(code) => {
                let [low, high] = (*code as u16).to_le_bytes();
                msg.extend_from_slice(&[0, 2, 0, 0, low, 0, 0, high]);
            }
            Macro::Mouse(MouseEvent(action, modifier)) => {
                let mut mouse_data = [1u8, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                mouse_data[4] = modifier.map_or(0, |m| get_mouse_modifier_code(&m));

                match action {
                    MouseAction::Move(dx, dy) => {
                        mouse_data[10] = *dx as u8;
                        mouse_data[13] = *dy as u8;
                    }
                    MouseAction::Drag(_buttons, _dx, _dy) => {
                        bail!("Mouse Drag action is not supported");
                    }
                    MouseAction::Click(buttons) => {
                        mouse_data[7] = self.to_mouse_button(buttons)?;
                    }
                    MouseAction::Wheel(delta) => {
                        mouse_data[16] = *delta as u8;
                    }
                }

                msg.extend_from_slice(&mouse_data);
            }
        };

        send_message(output, &msg);

        // Finish key binding
        send_message(output, &[0x03, 0xfd, 0xfe, 0xff]);

        Ok(())
    }

    fn set_led(&mut self, args: &[String], output: &mut Vec<u8>) -> Result<()> {
        let (layer, config) = parse_led_config(args)?;

        let mut save = [0u8; LED_PACKET_SIZE];
        save[..LED_SAVE_COMMAND.len()].copy_from_slice(&LED_SAVE_COMMAND);
        output.extend_from_slice(&save);
        output.extend_from_slice(&led_packet(layer, &config));
        Ok(())
    }
}

impl Keyboard8850_4x4 {
    pub fn new() -> Self {
        Self
    }

    fn to_key_id(&self, key: Key) -> Result<u8> {
        const MAX_NUMBER_OF_BUTTONS: u8 = 16;
        match key {
            Key::Button(n) if n >= MAX_NUMBER_OF_BUTTONS => {
                Err(anyhow::anyhow!("invalid key index"))
            }
            Key::Button(n) => Ok(n + 1),
            Key::Knob(n, action) => Ok(MAX_NUMBER_OF_BUTTONS + 1 + 3 * n + (action as u8)),
        }
    }

    fn to_mouse_button(&self, buttons: &MouseButtons) -> Result<u8> {
        ensure!(!buttons.is_empty(), "buttons must be given for click macro");
        let mut button_bitmap = 0u8;
        for button in buttons.iter() {
            match button {
                MouseButton::Left => button_bitmap |= 1,
                MouseButton::Right => button_bitmap |= 2,
                MouseButton::Middle => button_bitmap |= 4,
            };
        }
        Ok(button_bitmap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::{
        assert_messages, KeyboardEvent, MacroOptions, Modifiers, WellKnownCode,
    };

    #[track_caller]
    fn assert_led_message(actual: &[u8], expected_led: &[u8]) {
        let mut expected = {
            let mut save = vec![0u8; LED_PACKET_SIZE];
            save[..LED_SAVE_COMMAND.len()].copy_from_slice(&LED_SAVE_COMMAND);
            save
        };
        let mut led = expected_led.to_vec();
        led.resize(LED_PACKET_SIZE, 0);
        expected.extend_from_slice(&led);
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_modifier_only_key_bytes() {
        let keyboard = Keyboard8850_4x4::new();
        let mut output = Vec::new();

        let shift = Macro::Keyboard(KeyboardEvent(
            MacroOptions::default(),
            vec![Accord::new(Modifier::Shift, None)],
        ));
        keyboard
            .bind_key(0, Key::Button(0), &shift, &mut output)
            .unwrap();

        assert_messages(
            &output,
            &[
                &[
                    0x03, 0xfd, 0x01, 0x01, 0x01, // header
                    0x00, 0x01, // sequence length
                    0x00, 0x00, 0xf2, // Shift
                ],
                &[0x03, 0xfd, 0xfe, 0xff],
            ],
        );
    }

    #[test]
    fn test_modifier_only_multiple_modifiers_bytes() {
        let keyboard = Keyboard8850_4x4::new();
        let mut output = Vec::new();

        let mut modifiers = Modifiers::empty();
        modifiers.insert(Modifier::Ctrl);
        modifiers.insert(Modifier::Shift);
        let ctrl_shift = Macro::Keyboard(KeyboardEvent(
            MacroOptions::default(),
            vec![Accord::new(modifiers, None)],
        ));
        keyboard
            .bind_key(0, Key::Button(0), &ctrl_shift, &mut output)
            .unwrap();

        assert_messages(
            &output,
            &[
                &[
                    0x03, 0xfd, 0x01, 0x01, 0x01, // header
                    0x00, 0x02, // sequence length
                    0x00, 0x00, 0xf1, // Ctrl
                    0x00, 0x00, 0xf2, // Shift
                ],
                &[0x03, 0xfd, 0xfe, 0xff],
            ],
        );
    }

    #[test]
    fn test_modifier_and_key_bytes() {
        let keyboard = Keyboard8850_4x4::new();
        let mut output = Vec::new();

        let shift_s = Macro::Keyboard(KeyboardEvent(
            MacroOptions::default(),
            vec![Accord::new(Modifier::Shift, Some(WellKnownCode::S.into()))],
        ));
        keyboard
            .bind_key(0, Key::Button(0), &shift_s, &mut output)
            .unwrap();

        assert_messages(
            &output,
            &[
                &[
                    0x03, 0xfd, 0x01, 0x01, 0x01, // header
                    0x00, 0x02, // sequence length
                    0x00, 0x00, 0xf2, // Shift
                    0x00, 0x00, 0x16, // S
                ],
                &[0x03, 0xfd, 0xfe, 0xff],
            ],
        );
    }

    #[test]
    fn test_led_uniform_color_bytes() {
        let mut keyboard = Keyboard8850_4x4::new();
        let mut output = Vec::new();

        let args: Vec<String> = vec!["led".into(), "0".into(), "static".into(), "ff0000".into()];
        keyboard.set_led(&args, &mut output).unwrap();

        let mut expected = vec![0x03, 0xfe, 0xb0, 0x00, 0x01];
        for _ in 0..NUM_LED_KEYS {
            expected.extend_from_slice(&[0xff, 0x00, 0x00]);
        }

        assert_led_message(&output, &expected);
    }

    #[test]
    fn test_led_off_is_static_black_bytes() {
        let mut keyboard = Keyboard8850_4x4::new();
        let mut output = Vec::new();

        let args: Vec<String> = vec!["led".into(), "2".into(), "off".into(), "ff0000".into()];
        keyboard.set_led(&args, &mut output).unwrap();

        let mut expected = vec![0x03, 0xfe, 0xb0, 0x02, 0x01];
        expected.extend_from_slice(&[0; NUM_LED_KEYS * 3]);

        assert_led_message(&output, &expected);
    }

    #[test]
    fn test_led_mode_numbers_and_names() {
        assert_eq!(parse_led_mode("off").unwrap(), LedMode::Off);
        assert_eq!(parse_led_mode("static").unwrap(), LedMode::Static);
        assert_eq!(parse_led_mode("1").unwrap(), LedMode::Static);
        assert_eq!(parse_led_mode("reactive").unwrap(), LedMode::Reactive);
        assert_eq!(parse_led_mode("2").unwrap(), LedMode::Reactive);
        assert_eq!(parse_led_mode("ripple").unwrap(), LedMode::Ripple);
        assert_eq!(parse_led_mode("3").unwrap(), LedMode::Ripple);
        assert_eq!(parse_led_mode("rainbow").unwrap(), LedMode::Rainbow);
        assert_eq!(parse_led_mode("4").unwrap(), LedMode::Rainbow);
        assert!(parse_led_mode("0").is_err());
        assert!(parse_led_mode("5").is_err());
    }

    #[test]
    fn test_led_per_key_colors_bytes() {
        let mut keyboard = Keyboard8850_4x4::new();
        let mut output = Vec::new();

        let mut args: Vec<String> = vec!["led".into(), "1".into(), "rainbow".into()];
        args.extend((0..NUM_LED_KEYS).map(|i| format!("{:02x}{:02x}{:02x}", i, i + 1, i + 2)));

        keyboard.set_led(&args, &mut output).unwrap();

        let mut expected = vec![0x03, 0xfe, 0xb0, 0x01, 0x04];
        for i in 0..NUM_LED_KEYS {
            expected.extend_from_slice(&[i as u8, (i + 1) as u8, (i + 2) as u8]);
        }

        assert_led_message(&output, &expected);
    }

    #[test]
    fn test_led_rejects_invalid_arguments() {
        let mut keyboard = Keyboard8850_4x4::new();
        let mut output = Vec::new();

        for args in [
            vec!["led", "3", "1"],
            vec!["led", "0", "0"],
            vec!["led", "0", "5"],
            vec!["led", "0", "6"],
            vec!["led", "0", "not-a-mode"],
            vec!["led", "0", "1", "not-a-color"],
            vec!["led", "0", "1", "ff0000", "00ff00"],
        ] {
            let args: Vec<String> = args.into_iter().map(Into::into).collect();
            assert!(keyboard.set_led(&args, &mut output).is_err(), "{args:?}");
        }
    }
}
