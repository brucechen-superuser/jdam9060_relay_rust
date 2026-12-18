use crate::conn::RelayConn;
use crate::logic::{collect_io_report, verify_all_relays, verify_single_relay};
use crate::types::{ConnMode, RELAY_COUNT};

mod conn;
mod logic;
mod proto;
mod types;
mod ui;

/// 在非 Modbus TCP 模式下，檢查線圈 `0x0100` 是否為 Modbus RTU；若不是則嘗試切換並回讀確認。
async fn init_protocol_mode_if_needed(conn: &mut RelayConn) {
    if conn.config.mode == ConnMode::ModbusTcp {
        return;
    }

    println!("\n[系統] 正在檢查模組通訊協定模式...");
    match conn.read_protocol_mode().await {
        Ok(true) => {
            println!("[繼電器資訊] 模組目前為 Modbus RTU 模式 (線圈 0x0100 = 0x01)。");
        }
        Ok(false) => {
            println!("[系統] 偵測到模組目前非 Modbus RTU 模式，正在自動切換至 Modbus RTU 模式...");
            match conn.set_modbus_rtu_mode().await {
                Ok(true) => {
                    println!("[繼電器資訊] 已自動設定為 Modbus RTU 模式 (線圈 0x0100 = 0x01)。");
                }
                Ok(false) => {
                    println!("[警告] 自動切換 Modbus RTU 模式未生效，目前仍為非 RTU 模式。");
                }
                Err(err) => {
                    println!("[警告] 切換 Modbus RTU 模式失敗：{}", err);
                }
            }
        }
        Err(err) => {
            println!("[警告] 通訊協定模式檢查失敗：{}", err);
        }
    }
}

/// 若連線能力支援，查詢並印出模組韌體版本；否則印出略過說明。
async fn init_firmware_info(conn: &mut RelayConn) {
    if !conn.config.caps.supports_fw_version {
        println!("[繼電器資訊] WAR0070 閘道模式僅開放線圈控制 (FC01/FC05)，已略過版本與 DI 讀取。");
        return;
    }

    println!("\n[系統] 正在確認 Firmware 版本...");
    match conn.read_firmware_version().await {
        Ok(ver) => println!("[繼電器資訊] Firmware 版本：{}", ver),
        Err(err) => println!("[繼電器資訊] 無法讀取 Firmware 版本 - {}", err),
    }
}

/// 蒐集並印出目前模組 I/O 狀態（啟動同步或主選單選項 4）。
async fn sync_and_print_status(conn: &mut RelayConn, is_startup: bool) {
    if is_startup {
        println!("\n[系統] 正在確認 4 路繼電器開關與 4 路外部輸入狀態...");
    } else {
        println!("\n[系統] 正在同步模組狀態（繼電器開關、數位輸入準位與計數值）...");
    }

    match collect_io_report(conn).await {
        Ok(report) => {
            ui::print_io_report(&report);
            if !is_startup && !report.has_di {
                println!("\n[系統] 不支援 DI 即時準位／計數值");
            }
        }
        Err(err) => {
            let label = if is_startup { "初始狀態" } else { "狀態" };
            println!("[警告] {}讀取失敗：{}", label, err);
            if is_startup {
                println!("       您仍可繼續操作選單（例如重新讀取或切換連線）。");
            }
        }
    }
}

/// 處理單一繼電器獨立開關（選項 1）。
async fn handle_single_relay_action(conn: &mut RelayConn) {
    let Some(channel) = ui::prompt_relay_channel() else {
        return;
    };
    let relay_name = format!("RL{}", channel + 1);
    let Some(turn_on) = ui::prompt_on_off(&relay_name) else {
        return ;
    };

    println!(
        "\n  [系統] 設定 {} {}...",
        relay_name,
        if turn_on { "ON" } else { "OFF" }
    );
    match verify_single_relay(conn, channel, turn_on).await {
        Ok(states) => {
            println!(
                "         檢查完成！目前狀態：\n         [{}]",
                ui::format_relays_line(&states)
            );
        }
        Err(err) => {
            println!("\n[通訊錯誤] {}", err);
        }
    }
}

/// 處理批次全部 ON（選項 2）或全部 OFF（選項 3）。
async fn handle_all_relays_action(conn: &mut RelayConn, turn_on: bool) {
    let label = if turn_on { "ON" } else { "OFF" };
    let targets = [turn_on; RELAY_COUNT];

    println!("\n  [系統] 設定全部 RL {}...", label);
    match verify_all_relays(conn, &targets).await {
        Ok(states) => {
            println!(
                "         全部 {} 設定完成！目前狀態：\n         [{}]",
                label,
                ui::format_relays_line(&states)
            );
        }
        Err(err) => {
            println!("\n[通訊錯誤] {}", err);
        }
    }
}

/// 主選單互動迴圈，直到使用者輸入 `q` 離開。
async fn run_main_menu_loop(conn: &mut RelayConn) {
    loop {
        match ui::prompt_main_action() {
            'q' => {
                println!("結束程式。");
                break;
            }
            '1' => handle_single_relay_action(conn).await,
            '2' => handle_all_relays_action(conn, true).await,
            '3' => handle_all_relays_action(conn, false).await,
            '4' => sync_and_print_status(conn, false).await,
            _ => println!("輸入無效，請輸入 1 ~ 4 或 q"),
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let Some(mode) = ui::prompt_conn_mode() else {
        println!("無效的選項，程式結束。");
        return Ok(());
    };

    let config = ui::build_conn_config_from_mode(mode);
    let mut conn = RelayConn::new(config);

    println!("\n================================================================================");
    println!("[系統] 正在讀取模組狀態（繼電器開關、數位輸入準位與計數值）...");
    println!("================================================================================");

    if let Err(err) = conn.open().await {
        println!("[繼電器資訊] 連接失敗：{}", err);
        let _ = conn.close().await;
        return Ok(());
    }
    println!(
        "[繼電器資訊] 已成功建立連線，目標位址: {}:{}（模式: {:?}）",
        conn.config.target_addr, conn.config.port, conn.config.mode
    );

    init_firmware_info(&mut conn).await;
    init_protocol_mode_if_needed(&mut conn).await;
    sync_and_print_status(&mut conn, true).await;

    println!("\n================================================================================");
    run_main_menu_loop(&mut conn).await;

    conn.close().await?;
    println!("[系統] 連線已關閉。");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conn::ConnConfig;

    #[tokio::test]
    async fn test_init_protocol_skips_modbus_tcp() {
        let cfg = ConnConfig::new(ConnMode::ModbusTcp, "127.0.0.1", 502);
        let mut conn = RelayConn::new(cfg);
        init_protocol_mode_if_needed(&mut conn).await;
    }

    #[tokio::test]
    async fn test_init_firmware_skips_when_unsupported() {
        let cfg = ConnConfig::new(ConnMode::ModbusTcp, "127.0.0.1", 502);
        let mut conn = RelayConn::new(cfg);
        init_firmware_info(&mut conn).await;
    }
}
