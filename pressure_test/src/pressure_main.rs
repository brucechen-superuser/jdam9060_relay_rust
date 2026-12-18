mod pressure_conn;
mod pressure_proto;
mod pressure_runner;
mod pressure_types;

use std::env;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use jdam9060_relay::types::{ConnMode, DEFAULT_BAUDRATE, DEFAULT_SLAVE_ID};

use crate::pressure_conn::{
    p_conn_create, p_conn_destroy, p_conn_open, p_conn_read_protocol_mode,
    p_conn_set_modbus_rtu_mode, PressureConnHandle,
};
use crate::pressure_runner::{
    p_runner_exec_step, p_runner_logger_flush, p_runner_logger_init, p_runner_parse_args,
    p_runner_sleep_ms,
};
use crate::pressure_types::{PressureCliOpts, PressureLogger, PressureStatus, PRESSURE_RELAY_COUNT};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadOutcome {
    Line,
    Quit,
    Interrupted,
}

fn p_starts_with_com(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3
        && (b[0] == b'c' || b[0] == b'C')
        && (b[1] == b'o' || b[1] == b'O')
        && (b[2] == b'm' || b[2] == b'M')
}

async fn p_read_line_async(prompt: &str) -> (ReadOutcome, String) {
    print!("{prompt}");
    let _ = io::stdout().flush();

    let read_task = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        match io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end_matches(&['\r', '\n'][..]).trim().to_string()),
        }
    });

    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            println!("\n[系統] 收到 Ctrl+C，程式結束。");
            let _ = io::stdout().flush();
            (ReadOutcome::Interrupted, String::new())
        }
        res = read_task => match res {
            Ok(Some(s)) if s.eq_ignore_ascii_case("q") => {
                println!("\n[系統] 輸入 q，程式結束。");
                let _ = io::stdout().flush();
                (ReadOutcome::Quit, String::new())
            }
            Ok(Some(s)) => (ReadOutcome::Line, s),
            Ok(None) | Err(_) => (ReadOutcome::Quit, String::new()),
        }
    }
}

async fn p_prompt_usb_port() -> Option<String> {
    println!("\n請選擇 USB 序列埠路徑：");
    println!("  (1) /dev/cu.usbserial-0001");
    println!("  (2) /dev/ttyUSB0");
    println!("  (3) 自行輸入");

    loop {
        let (outcome, choice) =
            p_read_line_async("請輸入選項 (1-3，直接按 Enter 預設 1，輸入 q 離開): ").await;
        match outcome {
            ReadOutcome::Quit | ReadOutcome::Interrupted => return None,
            ReadOutcome::Line => {}
        }

        if choice.is_empty() || choice == "1" {
            return Some("/dev/cu.usbserial-0001".to_string());
        }
        if choice == "2" {
            return Some("/dev/ttyUSB0".to_string());
        }
        if choice == "3" {
            loop {
                let (c_outcome, custom) = p_read_line_async(
                    "請輸入序列埠路徑 (例如 /dev/ttyUSB1 或 COM3，輸入 q 離開): ",
                )
                .await;
                match c_outcome {
                    ReadOutcome::Quit | ReadOutcome::Interrupted => return None,
                    ReadOutcome::Line => {}
                }

                if custom.is_empty() {
                    println!("序列埠路徑不可為空，請重新輸入。");
                    continue;
                }
                if !custom.starts_with('/') && !p_starts_with_com(&custom) {
                    return Some(format!("/dev/{}", custom));
                } else {
                    return Some(custom);
                }
            }
        }
        println!("輸入無效，請輸入 1、2、3 或 q。");
    }
}

async fn p_prompt_tcp() -> Option<(String, u16)> {
    let (ip_outcome, ip_buf) = p_read_line_async(
        "\n請輸入 Modbus TCP IP (直接按 Enter 預設 192.168.2.1，輸入 q 離開): ",
    )
    .await;
    match ip_outcome {
        ReadOutcome::Quit | ReadOutcome::Interrupted => return None,
        ReadOutcome::Line => {}
    }

    let ip = if ip_buf.is_empty() {
        "192.168.2.1".to_string()
    } else {
        ip_buf
    };

    loop {
        let (p_outcome, port_buf) =
            p_read_line_async("請輸入 Port (直接按 Enter 預設 502，輸入 q 離開): ").await;
        match p_outcome {
            ReadOutcome::Quit | ReadOutcome::Interrupted => return None,
            ReadOutcome::Line => {}
        }

        let port = if port_buf.is_empty() {
            502
        } else {
            port_buf.parse::<u16>().unwrap_or(0)
        };
        if (1..=65535).contains(&port) {
            return Some((ip, port));
        }
        println!("Port 必須介於 1 ~ 65535 之間，請重新輸入。");
    }
}

async fn p_prompt_intervals() -> Option<(f64, f64)> {
    println!("\n請設定壓力測試節奏（輸入 q 離開）：");
    let on_time = loop {
        let (outcome, buf) =
            p_read_line_async("請輸入 ON 狀態持續時間 (秒) (直接按 Enter 預設 3.0): ").await;
        match outcome {
            ReadOutcome::Quit | ReadOutcome::Interrupted => return None,
            ReadOutcome::Line => {}
        }

        let val = if buf.is_empty() {
            3.0
        } else {
            buf.parse::<f64>().unwrap_or(-1.0)
        };
        if val >= 0.0 {
            break val;
        }
        println!("持續時間不可為負數，請重新輸入。");
    };

    let off_time = loop {
        let (outcome, buf) =
            p_read_line_async("請輸入 OFF 狀態持續時間 (秒) (直接按 Enter 預設 2.0): ").await;
        match outcome {
            ReadOutcome::Quit | ReadOutcome::Interrupted => return None,
            ReadOutcome::Line => {}
        }

        let val = if buf.is_empty() {
            2.0
        } else {
            buf.parse::<f64>().unwrap_or(-1.0)
        };
        if val >= 0.0 {
            break val;
        }
        println!("持續時間不可為負數，請重新輸入。");
    };

    if (on_time > 0.0 && on_time < 0.05) || (off_time > 0.0 && off_time < 0.05) {
        println!("[警告] 間隔時間小於 50ms，可能接近繼電器機械切換極限 (3ms/2ms)。");
    }

    Some((on_time, off_time))
}

async fn p_sleep_sec_interruptible(sec: f64, stop_flag: &AtomicBool) {
    let mut rem = sec;
    while !stop_flag.load(Ordering::Relaxed) && rem > 0.0 {
        let step = if rem > 0.1 { 0.1 } else { rem };
        p_runner_sleep_ms((step * 1000.0) as i32).await;
        rem -= step;
    }
}

async fn p_init_usb_rtu(handle: &mut PressureConnHandle) {
    if handle.conn.config.mode != ConnMode::UsbRtu {
        return;
    }
    let mut is_rtu: i32 = 0;
    let st = p_conn_read_protocol_mode(handle, &mut is_rtu).await;
    if st != PressureStatus::Ok {
        println!("[警告] 檢查通訊協定模式時發生例外: {}", handle.last_error);
        return;
    }
    if is_rtu != 0 {
        println!("[系統] 模組目前已為 Modbus RTU 模式。");
        return;
    }
    println!("[系統] 正在切換模組至 Modbus RTU 模式...");
    let st = p_conn_set_modbus_rtu_mode(handle, &mut is_rtu).await;
    if st != PressureStatus::Ok {
        println!("[警告] 切換 Modbus RTU 模式時發生例外: {}", handle.last_error);
        return;
    }
    if is_rtu != 0 {
        println!("[系統] 已成功切換為 Modbus RTU 模式。");
    } else {
        println!("[警告] 自動切換 Modbus RTU 模式未生效。");
    }
}

async fn p_run_loop(
    handle: &mut PressureConnHandle,
    mut logger: Option<&mut PressureLogger>,
    stop_flag: &AtomicBool,
) -> i32 {
    while !stop_flag.load(Ordering::Relaxed) {
        for ch in 0..PRESSURE_RELAY_COUNT {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            let (on_t, off_t) = match logger.as_deref() {
                Some(lg) => (lg.on_time, lg.off_time),
                None => (3.0, 2.0),
            };

            if p_runner_exec_step(handle, logger.as_deref_mut(), ch, true, on_t).await == 0 {
                return 1;
            }
            p_sleep_sec_interruptible(on_t, stop_flag).await;
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }

            if p_runner_exec_step(handle, logger.as_deref_mut(), ch, false, off_t).await == 0 {
                return 1;
            }
            p_sleep_sec_interruptible(off_t, stop_flag).await;
        }
    }
    0
}

async fn wait_for_stop_signal(stop_flag: Arc<AtomicBool>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = sigterm.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }

    println!("\n[系統] 收到終止訊號 (Ctrl+C / SIGTERM)，正在安全結束壓力測試...");
    let _ = io::stdout().flush();
    stop_flag.store(true, Ordering::SeqCst);
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().collect();
    let mut opts = PressureCliOpts::default();
    if p_runner_parse_args(&args, &mut opts) != 0 {
        let prog = args.first().map(|s| s.as_str()).unwrap_or("pressure_test");
        println!(
            "參數格式錯誤。用法: {} [--mode usb|tcp] [--usb-port PATH] [--ip IP] [--port PORT] [--on SEC] [--off SEC]",
            prog
        );
        std::process::exit(1);
    }

    let (mut handle, conn_type) = if opts.mode_specified {
        if opts.mode == ConnMode::UsbRtu {
            (
                p_conn_create(
                    ConnMode::UsbRtu,
                    &opts.usb_port,
                    0,
                    DEFAULT_BAUDRATE,
                    DEFAULT_SLAVE_ID,
                ),
                "usb",
            )
        } else {
            if !(1..=65535).contains(&opts.port) {
                println!("[致命錯誤] Port 必須介於 1 ~ 65535 之間。");
                std::process::exit(1);
            }
            (
                p_conn_create(
                    ConnMode::ModbusTcp,
                    &opts.ip,
                    opts.port,
                    DEFAULT_BAUDRATE,
                    DEFAULT_SLAVE_ID,
                ),
                "modbus_tcp",
            )
        }
    } else {
        println!("\n================================================================================");
        println!("=== JDAM-9060D 壓力測試腳本 ===");
        println!("請選擇連線方式：");
        println!("  1. 透過 USB 連線");
        println!("  2. 透過 Modbus TCP 連線");

        let m_choice = loop {
            let (outcome, line) =
                p_read_line_async("請輸入選項 (1 或 2，直接按 Enter 預設 2，輸入 q 離開): ").await;
            match outcome {
                ReadOutcome::Quit => std::process::exit(0),
                ReadOutcome::Interrupted => std::process::exit(130),
                ReadOutcome::Line => {}
            }

            if line.is_empty() || line == "2" {
                break 2;
            }
            if line == "1" {
                break 1;
            }
            println!("輸入無效，請輸入 1、2 或 q。");
        };

        if m_choice == 1 {
            let Some(port_path) = p_prompt_usb_port().await else {
                std::process::exit(130);
            };
            opts.usb_port = port_path;
            (
                p_conn_create(
                    ConnMode::UsbRtu,
                    &opts.usb_port,
                    0,
                    DEFAULT_BAUDRATE,
                    DEFAULT_SLAVE_ID,
                ),
                "usb",
            )
        } else {
            let Some((ip, port)) = p_prompt_tcp().await else {
                std::process::exit(130);
            };
            opts.ip = ip;
            opts.port = port;
            (
                p_conn_create(
                    ConnMode::ModbusTcp,
                    &opts.ip,
                    opts.port,
                    DEFAULT_BAUDRATE,
                    DEFAULT_SLAVE_ID,
                ),
                "modbus_tcp",
            )
        }
    };

    if !opts.mode_specified {
        let Some((on_t, off_t)) = p_prompt_intervals().await else {
            p_conn_destroy(handle).await;
            std::process::exit(130);
        };
        opts.on_time = on_t;
        opts.off_time = off_t;
    }

    if opts.on_time < 0.0 || opts.off_time < 0.0 {
        println!("[致命錯誤] ON/OFF 持續時間不可為負數。");
        p_conn_destroy(handle).await;
        std::process::exit(1);
    }

    println!("\n[系統] 正在建立連線...");
    if p_conn_open(&mut handle).await != PressureStatus::Ok {
        println!(
            "[致命錯誤] 連線建立失敗 ({})，測試腳本已停止。",
            if handle.last_error.is_empty() {
                "無法建立連線"
            } else {
                &handle.last_error
            }
        );
        p_conn_destroy(handle).await;
        std::process::exit(1);
    }
    println!("[系統] 連線成功！");

    p_init_usb_rtu(&mut handle).await;

    let log_dir = env::var("PRESSURE_LOG_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ".".to_string());

    let mut logger = PressureLogger::default();
    let logger_ok = p_runner_logger_init(
        &mut logger,
        conn_type,
        &log_dir,
        opts.on_time,
        opts.off_time,
    ) == 0;

    println!("\n[系統] 壓力測試已啟動！");
    println!(
        "       Log 檔案位置: {}",
        if logger_ok { &logger.log_path } else { "(無法建立)" }
    );
    println!(
        "       測試節奏: ON {:.6}s / OFF {:.6}s",
        opts.on_time, opts.off_time
    );
    println!("       (提示：按 Ctrl+C 或執行 pm2 stop 可隨時安全停止測試)\n");

    let stop_flag = Arc::new(AtomicBool::new(false));
    let signal_task = tokio::spawn(wait_for_stop_signal(Arc::clone(&stop_flag)));

    let exit_code = {
        let loop_fut = p_run_loop(
            &mut handle,
            if logger_ok { Some(&mut logger) } else { None },
            &stop_flag,
        );
        tokio::pin!(loop_fut);
        tokio::select! {
            code = &mut loop_fut => code,
            _ = tokio::signal::ctrl_c() => {
                println!("\n[系統] 收到 Ctrl+C，正在安全結束壓力測試...");
                let _ = io::stdout().flush();
                stop_flag.store(true, Ordering::SeqCst);
                0
            }
        }
    };

    signal_task.abort();

    p_conn_destroy(handle).await;

    if logger_ok {
        p_runner_logger_flush(&logger);
        println!("\n[系統] 壓力測試結束。最終統計已寫入: {}", logger.log_path);
    }

    std::process::exit(exit_code);
}