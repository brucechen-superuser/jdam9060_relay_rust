use std::io::{self, BufRead, Write};

use crate::types:: {
    ConnMode, IoReport, DEFAULT_BAUDRATE, DEFAULT_MODBUS_TCP_PORT,
    DEFAULT_SLAVE_ID, DEFAULT_TARGET_IP, DEFAULT_TCP_TRANSPARENT_PORT,
    DI_COUNT, RELAY_COUNT,
};

/// 將繼電器狀態陣列格式化為單行字串（例如 `"RL1: ON | RL2: OFF | ..."`）。
pub fn format_relays_line(states: &[bool; RELAY_COUNT]) -> String {
    states
        .iter()
        .enumerate()
        .map(|(i, &on)| format!("RL{}: {}", i + 1, if on { "ON" } else { "OFF" }))
        .collect::<Vec<_>>()
        .join(" | ")
}

/// 格式化完整 I/O 報表文字（含繼電器狀態與可選的 DI 準位／計數值）。
pub fn format_io_report(report: &IoReport) -> String {
    let mut lines = vec![format!("[繼電器資訊] {}", format_relays_line(&report.relays))];
    if report.has_di {
        lines.push("[繼電器資訊] 數位輸入 DI 即時準位與計數值：".to_string());
        for i in 0..DI_COUNT {
            let lvl = if report.di_levels[i] {
                "1 (高準位)"
            } else {
                "0 (低準位)"
            };
            lines.push(format!(
                "  DI{}: 即時準位 = {} | 累計計數值 = {} 次",
                i, lvl, report.di_counters[i]
            ));
        }
    }
    lines.join("\n")
}

/// 印出完整 I/O 報表至標準輸出。
pub fn print_io_report(report: &IoReport) {
    println!("{}", format_io_report(report));
}

/// 解析連線方式輸入（空字串預設 `ConnMode::ModbusTcp`，無效輸入回傳 `None`）。
pub fn parse_conn_mode_input(raw: &str) -> Option<ConnMode> {
    match raw.trim() {
        "" | "3" => Some(ConnMode::ModbusTcp),
        "1" => Some(ConnMode::UsbRtu),
        "2" => Some(ConnMode::TcpTransparent),
        _ => None,
    }
}

/// 正規化序列埠路徑（若非 `/` 開頭且非 `COM` 開頭，自動補上 `/dev/`）。
pub fn normalize_serial_port_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.starts_with('/') || lower.starts_with("com") {
        Some(trimmed.to_string())
    } else {
        Some(format!("/dev/{}", trimmed))
    }
}

/// 解析繼電器通道選項（`1`~`4` 回傳 `Some(Some(0..=3))`；`b`/`back`/`q` 回傳 `Some(None)`；無效回傳 `None`）。
pub fn parse_relay_channel_input(raw: &str) -> Option<Option<usize>> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" => Some(Some(0)),
        "2" => Some(Some(1)),
        "3" => Some(Some(2)),
        "4" => Some(Some(3)),
        "b" | "back" | "q" => Some(None),
        _ => None,
    }
}

/// 解析 ON/OFF 輸入（`1`/`on` -> `Some(true)`，`2`/`off` -> `Some(false)`，其餘 `None`）。
pub fn parse_on_off_input(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "on" => Some(true),
        "2" | "off" => Some(false),
        _ => None,
    }
}

/// 解析主選單操作字元（空輸入回傳 `'\0'`，其餘回傳去空白後小寫首字元）。
pub fn parse_main_action_input(raw: &str) -> char {
    raw.trim()
        .chars()
        .next()
        .map(|c| c.to_ascii_lowercase())
        .unwrap_or('\0')
}

fn read_line_from<R: BufRead>(reader: &mut R) -> io::Result<String> {
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Ok(String::new());
    }
    Ok(line.trim_end_matches(&['\r', '\n'][..]).to_string())
}

fn prompt_conn_mode_from<R: BufRead, W: Write>(reader: &mut R, writer: &mut W) -> Option<ConnMode> {
    let _ = writeln!(writer, "請選擇連線方式：");
    let _ = writeln!(writer, "  1. USB 序列埠連線");
    let _ = writeln!(writer, "  2. Mode A: TCP 透傳連線");
    let _ = writeln!(writer, "  3. Mode B: Modbus TCP 連線");
    let _ = write!(writer, "請輸入選項 (1-3，直接按 Enter 預設 3): ");
    let _ = writer.flush();

    let input = read_line_from(reader).unwrap_or_default();
    parse_conn_mode_input(&input)
}

fn prompt_usb_port_from<R: BufRead, W: Write>(reader: &mut R, writer: &mut W) -> String {
    let _ = writeln!(writer, "\n請選擇 USB 序列埠路徑：");
    let _ = writeln!(writer, "  (1) /dev/cu.usbserial-0001");
    let _ = writeln!(writer, "  (2) /dev/ttyUSB0");
    let _ = writeln!(writer, "  (3) 自行輸入");

    loop {
        let _ = write!(writer, "請輸入選項 (1-3，直接按 Enter 預設 1): ");
        let _ = writer.flush();
        let choice = read_line_from(reader).unwrap_or_default();

        match choice.trim() {
            "" | "1" => return "/dev/cu.usbserial-0001".to_string(),
            "2" => return "/dev/ttyUSB0".to_string(),
            "3" => loop {
                let _ = write!(writer, "請輸入序列埠路徑 (例如 /dev/ttyUSB1 或 COM3): ");
                let _ = writer.flush();
                let custom = read_line_from(reader).unwrap_or_default();
                if let Some(path) = normalize_serial_port_path(&custom) {
                    return path;
                }
                let _ = writeln!(writer, "序列埠路徑不可為空，請重新輸入。");
            },
            _ => {
                let _ = writeln!(writer, "輸入無效，請輸入 1、2 或 3。");
            }
        }
    }
}

fn prompt_endpoint_from<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    default_ip: &str,
    default_port: u16,
) -> (String, u16) {
    let _ = write!(
        writer,
        "請輸入 WAR0070 IP 位址 (直接按 Enter 使用預設 {}): ",
        default_ip
    );
    let _ = writer.flush();
    let ip_input = read_line_from(reader).unwrap_or_default();
    let ip = if ip_input.trim().is_empty() {
        default_ip.to_string()
    } else {
        ip_input.trim().to_string()
    };

    let _ = write!(
        writer,
        "請輸入 TCP Port (直接按 Enter 使用預設 {}): ",
        default_port
    );
    let _ = writer.flush();
    let port_input = read_line_from(reader).unwrap_or_default();
    let port = if port_input.trim().is_empty() {
        default_port
    } else {
        port_input.trim().parse::<u16>().unwrap_or(default_port)
    };

    (ip, port)
}

fn prompt_relay_channel_from<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
) -> Option<usize> {
    let _ = writeln!(writer, "\n請選擇要控制的繼電器：");
    let _ = writeln!(writer, "  (1) RL 1");
    let _ = writeln!(writer, "  (2) RL 2");
    let _ = writeln!(writer, "  (3) RL 3");
    let _ = writeln!(writer, "  (4) RL 4");

    loop {
        let _ = write!(writer, "請輸入選項 (1-4，或輸入 b 返回主選單): ");
        let _ = writer.flush();
        let choice = read_line_from(reader).unwrap_or_default();
        match parse_relay_channel_input(&choice) {
            Some(ch) => return ch,
            None => {
                let _ = writeln!(writer, "輸入無效，請輸入 1 ~ 4 或 b 返回主選單。");
            }
        }
    }
}

fn prompt_on_off_from<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    relay_name: &str,
) -> Option<bool> {
    loop {
        let _ = write!(writer, "請選擇 {} 動作 - (1) ON (2) OFF: ", relay_name);
        let _ = writer.flush();
        let act = read_line_from(reader).unwrap_or_default();
        if let Some(val) = parse_on_off_input(&act) {
            return Some(val);
        }
        let _ = writeln!(writer, "輸入無效，請輸入 1 (ON) 或 2 (OFF)。");
    }
}

fn prompt_main_action_from<R: BufRead, W: Write>(reader: &mut R, writer: &mut W) -> char {
    let _ = writeln!(
        writer,
        "\n--------------------------------------------------------------------------------"
    );
    let _ = writeln!(writer, "請選擇操作：");
    let _ = writeln!(writer, "  (1) RL獨立開關");
    let _ = writeln!(writer, "  (2) 全部 ON");
    let _ = writeln!(writer, "  (3) 全部 OFF");
    let _ = writeln!(writer, "  (4) 讀取目前所有 RL 狀態與 DI 即時準位／計數值");
    let _ = writeln!(writer, "  (q) 離開");
    let _ = writeln!(
        writer,
        "--------------------------------------------------------------------------------"
    );
    let _ = write!(writer, "請輸入選項: ");
    let _ = writer.flush();

    let action = read_line_from(reader).unwrap_or_default();
    parse_main_action_input(&action)
}

/// 提示使用者選擇連線模式。
pub fn prompt_conn_mode() -> Option<ConnMode> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout();
    prompt_conn_mode_from(&mut reader, &mut stdout)
}

/// 提示使用者選擇或輸入 USB 序列埠路徑。
pub fn prompt_usb_port() -> String {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout =  io::stdout();
    prompt_usb_port_from(&mut reader, &mut stdout)
}

/// 提示使用者輸入目標 IP 與 TCP Port。
pub fn prompt_endpoint(default_ip: &str, default_port: u16) -> (String, u16) {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout();
    prompt_endpoint_from(&mut reader, &mut stdout, default_ip, default_port)
}

/// 提示使用者選擇繼電器通道（`Some(0..=3)` 為 RL1~RL4，`None` 為返回主選單）。
pub fn prompt_relay_channel() -> Option<usize> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout();
    prompt_relay_channel_from(&mut reader, &mut stdout)
}

/// 提示使用者選擇繼電器 ON / OFF。
pub fn prompt_on_off(relay_name: &str) -> Option<bool> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout();
    prompt_on_off_from(&mut reader, &mut stdout, relay_name)
}

/// 顯示主選單並取得操作字元。
pub fn prompt_main_action() -> char {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout();
    prompt_main_action_from(&mut reader, &mut stdout)
}

/// 依連線模式建立 `crate::conn::ConnConfig`。
pub fn build_conn_config_from_mode(mode: ConnMode) -> crate::conn::ConnConfig {
    let mut cfg = match mode {
        ConnMode::UsbRtu => {
            let port_path = prompt_usb_port();
            crate::conn::ConnConfig::new(ConnMode::UsbRtu, port_path, 0)
        }
        ConnMode::TcpTransparent => {
            let (ip, port) = prompt_endpoint(DEFAULT_TARGET_IP, DEFAULT_TCP_TRANSPARENT_PORT);
            crate::conn::ConnConfig::new(ConnMode::TcpTransparent, ip, port)
        }
        ConnMode::ModbusTcp => {
            let (ip, port) = prompt_endpoint(DEFAULT_TARGET_IP, DEFAULT_MODBUS_TCP_PORT);
            crate::conn::ConnConfig::new(ConnMode::ModbusTcp, ip, port)
        }
    };
    cfg.baudrate = DEFAULT_BAUDRATE;
    cfg.slave_id = DEFAULT_SLAVE_ID;
    cfg
}


#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn test_format_relays_line() {
        let states = [true, false, true, false];
        assert_eq!(
            format_relays_line(&states),
            "RL1: ON | RL2: OFF | RL3: ON | RL4: OFF"
        );
    }

    #[test]
    fn test_format_io_report_without_and_with_di() {
        let no_di = IoReport {
            relays: [false, true, false, false],
            has_di: false,
            ..IoReport::default()
        };
        let text_no_di = format_io_report(&no_di);
        assert!(text_no_di.contains("RL1: OFF | RL2: ON | RL3: OFF | RL4: OFF"));
        assert!(!text_no_di.contains("DI0:"));

        let with_di = IoReport {
            relays: [true, false, false, false],
            has_di: true,
            di_levels: [true, false, false, true],
            di_counters: [12, 0, 3, 99],
        };
        let text_with_di = format_io_report(&with_di);
        assert!(text_with_di.contains("DI0: 即時準位 = 1 (高準位) | 累計計數值 = 12 次"));
        assert!(text_with_di.contains("DI3: 即時準位 = 1 (高準位) | 累計計數值 = 99 次"));
    }

    #[test]
    fn test_parse_inputs() {
        assert_eq!(parse_conn_mode_input(""), Some(ConnMode::ModbusTcp));
        assert_eq!(parse_conn_mode_input("1"), Some(ConnMode::UsbRtu));
        assert_eq!(parse_conn_mode_input("2"), Some(ConnMode::TcpTransparent));
        assert_eq!(parse_conn_mode_input("9"), None);

        assert_eq!(
            normalize_serial_port_path("ttyUSB1").as_deref(),
            Some("/dev/ttyUSB1")
        );
        assert_eq!(
            normalize_serial_port_path("COM3").as_deref(),
            Some("COM3")
        );
        assert_eq!(
            normalize_serial_port_path("/dev/cu.usbserial-0001").as_deref(),
            Some("/dev/cu.usbserial-0001")
        );
        assert_eq!(normalize_serial_port_path("   "), None);

        assert_eq!(parse_relay_channel_input("2"), Some(Some(1)));
        assert_eq!(parse_relay_channel_input("b"), Some(None));
        assert_eq!(parse_relay_channel_input("x"), None);

        assert_eq!(parse_on_off_input("ON"), Some(true));
        assert_eq!(parse_on_off_input("2"), Some(false));
        assert_eq!(parse_on_off_input("?"), None);

        assert_eq!(parse_main_action_input("  Q\n"), 'q');
        assert_eq!(parse_main_action_input(""), '\0');
    }

    #[test]
    fn test_prompt_flows_with_cursor() {
        let mut reader = Cursor::new("\n");
        let mut out = Vec::new();
        assert_eq!(
            prompt_conn_mode_from(&mut reader, &mut out),
            Some(ConnMode::ModbusTcp)
        );

        let mut reader = Cursor::new("3\nttyUSB2\n");
        let mut out = Vec::new();
        assert_eq!(prompt_usb_port_from(&mut reader, &mut out), "/dev/ttyUSB2");

        let mut reader = Cursor::new("\n1502\n");
        let mut out = Vec::new();
        assert_eq!(
            prompt_endpoint_from(&mut reader, &mut out, "192.168.2.1", 502),
            ("192.168.2.1".to_string(), 1502)
        );

        let mut reader = Cursor::new("invalid\n3\n1\n");
        let mut out = Vec::new();
        assert_eq!(prompt_relay_channel_from(&mut reader, &mut out), Some(2));
        assert_eq!(prompt_on_off_from(&mut reader, &mut out, "RL3"), Some(true));

        let mut reader = Cursor::new("4\n");
        let mut out = Vec::new();
        assert_eq!(prompt_main_action_from(&mut reader, &mut out), '4');
    }

}