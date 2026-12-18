use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use tokio::time::sleep;
use jdam9060_relay::types::ConnMode;

use crate::pressure_conn::{p_conn_close, p_conn_control_and_verify_single, p_conn_open, PressureConnHandle};
use crate::pressure_proto::p_proto_format_hex;
use crate::pressure_types::{
    PressureCliOpts, PressureLogger, PressureStatus, PRESSURE_MAX_FAILS, PRESSURE_MAX_TXRX,
    PRESSURE_RELAY_COUNT,
};

const PRESSURE_FLUSH_INTERVAL_SEC: f64 = 15.0;
const PRESSURE_RECONNECT_MAX_RETRIES: i32 = 10;
const PRESSURE_RECONNECT_INIT_DELAY_MS: i32 = 1000;
const PRESSURE_RECONNECT_MAX_DELAY_MS: i32 = 5000;

static START_INSTANT: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn global_start_instant() -> Instant {
    *START_INSTANT.get_or_init(Instant::now)
}

pub fn p_runner_now_monotonic_sec() -> f64 {
    global_start_instant().elapsed().as_secs_f64()
}

pub fn p_runner_format_timestamp(buf: &mut String) {
    *buf = chrono::Local::now().format("%Y%m%d-%H:%M:%S.%3f").to_string();
}

pub fn p_runner_format_duration(elapsed_sec: f64, buf: &mut String) {
    let mut total_sec: u64 = if elapsed_sec > 0.0 {
        elapsed_sec as u64
    } else {
        0
    };
    let days = total_sec / 86400;
    total_sec %= 86400;
    let hours = total_sec / 3600;
    total_sec %= 3600;
    let minutes = total_sec / 60;
    let seconds = total_sec % 60;

    *buf = format!(
        "{} days | {} hours | {} minutes | {} seconds",
        days, hours, minutes, seconds
    );
}

pub fn p_runner_parse_args(args: &[String], opts: &mut PressureCliOpts) -> i32 {
    *opts = PressureCliOpts::default();
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--mode" if i + 1 < args.len() => {
                i += 1;
                opts.mode_specified = true;
                match args[i].as_str() {
                    "usb" => opts.mode = ConnMode::UsbRtu,
                    "tcp" => opts.mode = ConnMode::ModbusTcp,
                    _ => return -1,
                }
            }
            "--usb-port" if i + 1 < args.len() => {
                i += 1;
                opts.usb_port = args[i].clone();
            }
            "--ip" if i + 1 < args.len() => {
                i += 1;
                opts.ip = args[i].clone();
            }
            "--port" if i + 1 < args.len() => {
                i += 1;
                match args[i].parse::<u16>() {
                    Ok(p) => opts.port = p,
                    Err(_) => return -1,
                }
            }
            "--on" if i + 1 < args.len() => {
                i += 1;
                match args[i].parse::<f64>() {
                    Ok(v) => {
                        opts.has_on_time = true;
                        opts.on_time = v;
                    }
                    Err(_) => return -1,
                }
            }
            "--off" if i + 1 < args.len() => {
                i += 1;
                match args[i].parse::<f64>() {
                    Ok(v) => {
                        opts.has_off_time = true;
                        opts.off_time = v;
                    }
                    Err(_) => return -1,
                }
            }
            _ => return -1,
        }
        i += 1;
    }
    0
}

fn p_runner_ensure_dir(dir: &str) -> i32 {
    if dir.is_empty() {
        return -1;
    }
    let path = Path::new(dir);
    if path.exists() {
        return if path.is_dir() { 0 } else { -1 };
    }
    match fs::create_dir_all(path) {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

fn p_runner_logger_dump_recent_txrx(logger: &PressureLogger, reason: &str) {
    if logger.pkt_log_path.is_empty() || logger.txrx_stored == 0 {
        return;
    }
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&logger.pkt_log_path)
    {
        let _ = writeln!(
            file,
            "\n--- 異常封包快照 ({}) | 原因: {} ---",
            logger.last_update_ts, reason
        );
        let start_idx = if logger.txrx_stored < PRESSURE_MAX_TXRX {
            0
        } else {
            logger.txrx_head
        };
        for i in 0..logger.txrx_stored {
            let idx = (start_idx + i) % PRESSURE_MAX_TXRX;
            let _ = writeln!(file, "{}", logger.txrx_lines[idx]);
        }
    }
}

pub fn p_runner_logger_init(
    logger: &mut PressureLogger,
    conn_type: &str,
    log_dir: &str,
    on_time: f64,
    off_time: f64,
) -> i32 {
    *logger = PressureLogger::default();
    logger.conn_type = if conn_type.is_empty() {
        "usb".to_string()
    } else {
        conn_type.to_string()
    };
    logger.log_dir = if log_dir.is_empty() {
        ".".to_string()
    } else {
        log_dir.to_string()
    };
    logger.on_time = on_time;
    logger.off_time = off_time;
    logger.start_monotonic_sec = p_runner_now_monotonic_sec();
    logger.last_flush_monotonic_sec = logger.start_monotonic_sec;
    p_runner_format_timestamp(&mut logger.last_update_ts);

    let file_ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    logger.log_path = format!(
        "{}/{}_connection_{}.log",
        logger.log_dir, logger.conn_type, file_ts
    );
    logger.pkt_log_path = format!(
        "{}/{}_txrx_err_{}.log",
        logger.log_dir, logger.conn_type, file_ts
    );

    p_runner_ensure_dir(&logger.log_dir);
    p_runner_logger_flush(logger)
}

pub fn p_runner_logger_record(
    logger: &mut PressureLogger,
    channel: usize,
    is_on: bool,
    success: bool,
    reason: &str,
) {
    if channel >= PRESSURE_RELAY_COUNT {
        return;
    }
    p_runner_format_timestamp(&mut logger.last_update_ts);

    if success {
        logger.total_success += 1;
        if is_on {
            logger.rl[channel].on_success += 1;
        } else {
            logger.rl[channel].off_success += 1;
        }

        let now_sec = p_runner_now_monotonic_sec();
        if (now_sec - logger.last_flush_monotonic_sec) >= PRESSURE_FLUSH_INTERVAL_SEC {
            let _ = p_runner_logger_flush(logger);
            logger.last_flush_monotonic_sec = now_sec;
        }
    } else {
        logger.total_fail += 1;
        if is_on {
            logger.rl[channel].on_fail += 1;
        } else {
            logger.rl[channel].off_fail += 1;
        }
        if logger.fail_count < PRESSURE_MAX_FAILS {
            logger.fails.push(format!(
                "Connection fail: {} (Reason: RL{} {} - {})",
                logger.last_update_ts,
                channel + 1,
                if is_on { "ON" } else { "OFF" },
                reason
            ));
            logger.fail_count += 1;
        }
        p_runner_logger_dump_recent_txrx(logger, reason);
        let _ = p_runner_logger_flush(logger);
        logger.last_flush_monotonic_sec = p_runner_now_monotonic_sec();
    }
}

pub fn p_runner_logger_record_event(logger: &mut PressureLogger, reason: &str) {
    p_runner_format_timestamp(&mut logger.last_update_ts);
    if logger.fail_count < PRESSURE_MAX_FAILS {
        logger.fails.push(format!(
            "Connection fail: {} (Reason: {})",
            logger.last_update_ts, reason
        ));
        logger.fail_count += 1;
    }
    p_runner_logger_dump_recent_txrx(logger, reason);
    let _ = p_runner_logger_flush(logger);
    logger.last_flush_monotonic_sec = p_runner_now_monotonic_sec();
}

pub fn p_runner_logger_record_tx_rx(
    logger: &mut PressureLogger,
    tag: &str,
    tx_buf: &[u8],
    rx_buf: &[u8],
    note: &str,
) {
    if logger.pkt_log_path.is_empty() || note.is_empty() || note == "OK" {
        return;
    }

    let mut ts = String::new();
    let mut tx_hex = String::new();
    let mut rx_hex = String::new();
    p_runner_format_timestamp(&mut ts);
    p_proto_format_hex(tx_buf, &mut tx_hex);
    p_proto_format_hex(rx_buf, &mut rx_hex);

    if let Ok(mut pfp) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&logger.pkt_log_path)
    {
        let _ = writeln!(
            pfp,
            "[{}] [{}] TX: {} | RX: {} | {}",
            ts,
            if tag.is_empty() { "IO" } else { tag },
            tx_hex,
            rx_hex,
            note
        );
    }
    logger.txrx_count += 1;
}

pub fn p_runner_logger_flush(logger: &PressureLogger) -> i32 {
    if logger.log_path.is_empty() {
        return -1;
    }
    let tmp_path = format!("{}.tmp", logger.log_path);
    let elapsed = p_runner_now_monotonic_sec() - logger.start_monotonic_sec;
    let mut dur_buf = String::new();
    p_runner_format_duration(elapsed, &mut dur_buf);
    let total = logger.total_success + logger.total_fail;

    let mut content = String::new();
    content.push_str("=== 壓力測試紀錄 ===\n");
    content.push_str("【各通道統計】\n");
    for ch in 0..PRESSURE_RELAY_COUNT {
        content.push_str(&format!("RL{}:\n", ch + 1));
        content.push_str(&format!(
            "  ON  -> Success: {}, Fail: {}\n",
            logger.rl[ch].on_success, logger.rl[ch].on_fail
        ));
        content.push_str(&format!(
            "  OFF -> Success: {}, Fail: {}\n",
            logger.rl[ch].off_success, logger.rl[ch].off_fail
        ));
    }

    content.push_str("\n【失敗明細】\n");
    if logger.fail_count == 0 {
        content.push_str("無失敗紀錄。\n");
    } else {
        for f in &logger.fails {
            content.push_str(&format!("{}\n", f));
        }
    }

    content.push_str("\n==========================================\n");
    content.push_str(&format!("ON duration: {:.6} seconds\n", logger.on_time));
    content.push_str(&format!("OFF duration: {:.6} seconds\n", logger.off_time));
    content.push_str(&format!("Total Times: {}\n", total));
    content.push_str(&format!("Total success times: {}\n", logger.total_success));
    content.push_str(&format!("Total fail times: {}\n", logger.total_fail));
    content.push_str(&format!("Last update time: {}\n", logger.last_update_ts));
    content.push_str(&format!("Total running time: {}\n", dur_buf));
    content.push_str("==========================================\n");

    if fs::write(&tmp_path, content.as_bytes()).is_err() {
        return -1;
    }
    if fs::rename(&tmp_path, &logger.log_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return -1;
    }
    0
}

pub fn p_runner_is_disconnect(st: PressureStatus, handle: &PressureConnHandle) -> i32 {
    if st == PressureStatus::ErrTimeout || st == PressureStatus::ErrVerify {
        return 0;
    }
    if st == PressureStatus::ErrConn {
        return 1;
    }
    let msg = handle.last_error.as_str();
    if msg.contains("mismatching headers")
        || msg.contains("Broken pipe")
        || msg.contains("Connection reset")
        || msg.contains("Input/output error")
        || msg.contains("No such device")
        || msg.contains("中斷")
        || msg.contains("尚未建立")
    {
        return 1;
    }
    0
}

pub async fn p_runner_reconnect(
    handle: &mut PressureConnHandle,
    max_retries: i32,
    delay_ms: i32,
) -> i32 {
    let mut wait_ms = if delay_ms > 0 {
        delay_ms
    } else {
        PRESSURE_RECONNECT_INIT_DELAY_MS
    };

    println!(
        "\n[警告] 偵測到底層連線中斷，開始嘗試自動重連 (最多 {} 次)...",
        max_retries
    );
    p_conn_close(handle).await;

    for attempt in 1..=max_retries {
        p_runner_sleep_ms(wait_ms).await;
        println!(
            "  -> 第 {}/{} 次重新連線中 (間隔 {} ms)...",
            attempt, max_retries, wait_ms
        );
        if p_conn_open(handle).await == PressureStatus::Ok {
            println!("  [系統] 重新連線成功！繼續執行壓力測試。\n");
            return 1;
        }
        println!("  -> 重連失敗: {}", handle.last_error);
        if wait_ms < PRESSURE_RECONNECT_MAX_DELAY_MS {
            let next_ms = wait_ms * 2;
            wait_ms = next_ms.min(PRESSURE_RECONNECT_MAX_DELAY_MS);
        }
    }
    0
}

pub fn p_runner_print_step_result(
    channel: usize,
    turn_on: bool,
    success: bool,
    hold_time: f64,
    reason: &str,
) {
    let mut ts = String::new();
    p_runner_format_timestamp(&mut ts);
    let act_str = if turn_on { "ON" } else { "OFF" };
    let ch_num = channel + 1;

    if success {
        println!(
            "[{}]   [RL{} {}] 成功 - 狀態維持 {:.6} 秒...",
            ts, ch_num, act_str, hold_time
        );
    } else {
        println!(
            "[{}]   [RL{} {}] 失敗 - {}",
            ts, ch_num, act_str, reason
        );
    }
    let _ = io::stdout().flush();
}

pub async fn p_runner_exec_step(
    handle: &mut PressureConnHandle,
    mut logger: Option<&mut PressureLogger>,
    channel: usize,
    turn_on: bool,
    hold_time: f64,
) -> i32 {
    let mut states = [0i32; PRESSURE_RELAY_COUNT];
    let mut tx_buf = [0u8; 24];
    let mut rx_buf = [0u8; 24];
    let mut tx_len: usize = 0;
    let mut rx_len: usize = 0;

    let act_str = if turn_on { "ON" } else { "OFF" };
    let step_tag = format!("RL{} {}", channel + 1, act_str);

    let st = p_conn_control_and_verify_single(
        handle,
        channel,
        turn_on,
        Some(&mut states),
        Some(&mut tx_buf),
        Some(&mut tx_len),
        Some(&mut rx_buf),
        Some(&mut rx_len),
    )
    .await;

    let reason = if handle.last_error.is_empty() {
        "失敗".to_string()
    } else {
        handle.last_error.clone()
    };

    if st == PressureStatus::Ok {
        if let Some(lg) = logger.as_deref_mut() {
            p_runner_logger_record_tx_rx(lg, &step_tag, &tx_buf[..tx_len], &rx_buf[..rx_len], "OK");
            p_runner_logger_record(lg, channel, turn_on, true, "");
        }
        p_runner_print_tx_rx(&step_tag, &tx_buf[..tx_len], &rx_buf[..rx_len], "OK");
        p_runner_print_step_result(channel, turn_on, true, hold_time, "");
        return 1;
    }

    if let Some(lg) = logger.as_deref_mut() {
        p_runner_logger_record_tx_rx(lg, &step_tag, &tx_buf[..tx_len], &[], &reason);
        p_runner_logger_record(lg, channel, turn_on, false, &reason);
    }
    p_runner_print_tx_rx(&step_tag, &tx_buf[..tx_len], &[], &reason);
    p_runner_print_step_result(channel, turn_on, false, hold_time, &reason);

    if p_runner_is_disconnect(st, handle) != 0 {
        if p_runner_reconnect(
            handle,
            PRESSURE_RECONNECT_MAX_RETRIES,
            PRESSURE_RECONNECT_INIT_DELAY_MS,
        )
        .await
            != 0
        {
            return 1;
        }
        if let Some(lg) = logger.as_deref_mut() {
            p_runner_logger_record_event(lg, "底層連線中斷且自動重連多次皆失敗，終止測試");
        }
        println!("\n[致命錯誤] 底層連線中斷且自動重連多次皆失敗，終止測試。");
        return 0;
    }

    1
}

pub async fn p_runner_sleep_ms(ms: i32) {
    if ms <= 0 {
        return;
    }
    sleep(Duration::from_millis(ms as u64)).await;
}

pub fn p_runner_print_tx_rx(tag: &str, tx_buf: &[u8], rx_buf: &[u8], _note: &str) {
    let mut ts = String::new();
    let mut tx_hex = String::new();
    let mut rx_hex = String::new();
    p_runner_format_timestamp(&mut ts);
    p_proto_format_hex(tx_buf, &mut tx_hex);
    p_proto_format_hex(rx_buf, &mut rx_hex);

    println!(
        "[{}]   [{}]\n    TX: {}\n    RX: {}",
        ts,
        if tag.is_empty() { "IO" } else { tag },
        tx_hex,
        rx_hex
    );
    let _ = io::stdout().flush();
}