# JDAM-9060D Relay Controller & Pressure Test (Rust)

以 Rust 實作的 **ASKEY WAR0070**（802.11ah Wi-Fi HaLow / RS-485 閘道器）與 **JDAM-9060D**（4 路繼電器輸出、4 路隔離數位輸入 RS-485 I/O 模組）控制程式與壓力測試子專案，支援 USB RTU、TCP 透傳與 Modbus TCP 三種連線模式。

## 專案目錄結構

```text
jdam9060_relay_rust
├── .gitignore
├── Cargo.lock
├── Cargo.toml
├── Makefile
├── src/
│    ├── conn.rs
│    ├── lib.rs
│    ├── logic.rs
│    ├── main.rs
│    ├── proto.rs
│    ├── types.rs
│    └── ui.rs
│
└── pressure_test
     ├── Cargo.toml
     └── src/
          ├── pressure_conn.rs
          ├── pressure_main.rs
          ├── pressure_proto.rs
          ├── pressure_runner.rs
          └── pressure_types.rs
```

## 檔案與模組說明

### 根目錄與設定檔

* `.gitignore`：Git 忽略規則（如建置產物 `target/` 與本機測試記錄）。
* `Cargo.lock`：主專案相依套件版本鎖定檔。
* `Cargo.toml`：主專案 Cargo 設定與依賴宣告（`tokio`、`tokio-modbus`、`tokio-serial` 等）。
* `Makefile`：專案建置、檢查與清理自動化指令入口（`build`、`build-release`、`clean`、`check`）。

### 主程式模組（`src/`）

* `src/main.rs`：程式進入點，串接啟動流程（韌體版本查詢、線圈 `0x0100` 協定模式檢查／切換、初始 I/O 同步）、主選單互動迴圈與連線關閉。
* `src/lib.rs`：Crate 模組匯出與共用介面宣告。
* `src/conn.rs`：封裝 `ConnConfig`、能力旗標、逾時／重試、單一 `SerialStream` 依序切換 RTU 讀寫與 `tokio-modbus` `Context`（避免序列埠雙開導致 `Device or resource busy`）。
* `src/proto.rs`：CRC16 計算、RTU / MBAP 訊框組裝、例外碼判讀與自訂 `0x46:0x20` 韌體版本封包編解碼。
* `src/logic.rs`：位元遮罩／陣列展開、單路與全路狀態回讀驗證、非同步控制與 I/O 報表蒐集。
* `src/types.rs`：共用常數（`RELAY_COUNT`、`DI_COUNT`、`COIL_PROTOCOL_MODE`）、連線模式、能力結構、`IoReport` 與 `RelayError`。
* `src/ui.rs`：終端機互動提示、輸入解析／正規化、I/O 報表格式化與輸出。

### 壓力測試子專案（`pressure_test/`）

* `pressure_test/Cargo.toml`：壓力測試獨立 Crate 設定與依賴宣告。
* `pressure_test/src/pressure_types.rs`：壓力測試常數、模式／狀態列舉、通道統計、CLI 選項與紀錄器結構。
* `pressure_test/src/pressure_proto.rs`：CRC16、RTU／MBAP 封包組裝與十六進位格式化（維持 `p_proto_*` 命名）。
* `pressure_test/src/pressure_conn.rs`：壓力測試連線生命週期、FC01/FC05、協定模式切換與單步控制驗證（維持 `p_conn_*` 命名）。
* `pressure_test/src/pressure_runner.rs`：參數解析、時間戳記、原子替換統計 Log、異常封包快照、斷線偵測與退避重連（維持 `p_runner_*` 命名）。
* `pressure_test/src/pressure_main.rs`：壓力測試進入點，支援命令列參數（`--mode`、`--usb-port`、`--ip`、`--port`、`--on`、`--off`）與互動選單、訊號安全結束。

## Makefile 內容

```makefile
.PHONY: build build-release clean check dist

BIN_DIR := target/debug
KEEP_BINS := jdam9060_relay pressure_test

build:
	cargo build --workspace
	@find "$(BIN_DIR)" -mindepth 1 -maxdepth 1 \
		! -name 'jdam9060_relay' \
		! -name 'pressure_test' \
		-exec rm -rf {} +

build-release:
	cargo build --workspace --release

clean:
	cargo clean
	rm -rf target

check:
	cargo check --workspace
```

## 硬體與通訊規格摘要

* **JDAM-9060D**：
  * 介面：RS-485 兩線式（`DATA+`、`DATA-`），支援 1200～115200 bps（預設 9600 bps、8-N-1）。
  * 輸出：4 路繼電器輸出（RL1～RL4，含 SPST Form A 與 SPDT Form C），典型動作時間 3 ms、釋放時間 2 ms。
  * 輸入：4 路隔離數位輸入（DI0～DI3，含 16-bit 計數器，最高 100 Hz），隔離電壓 3750 Vrms。
* **ASKEY WAR0070**：
  * 802.11ah Wi-Fi HaLow 閘道器，具備 Ethernet LAN 與 RS-485（`12V/GND/D-/D+`）介面。
  * 預設 LAN IP 常見為 `192.168.2.1`，Modbus TCP 埠號常見為 `502`。
* **自訂功能碼 `0x46:0x20`**：
  * 用於讀取韌體版本；在 USB RTU 模式下需維持單一序列埠句柄管理，避免同時開啟兩個序列埠造成衝突。

## 建置與執行

```bash
# 使用 Makefile
make check
make build
make clean

# 主專案單元測試與啟動
cargo test
cargo run

# 壓力測試子專案
cd pressure_test
cargo test
cargo run -- --mode tcp --ip 192.168.2.1 --port 502 --on 3.0 --off 2.0
```

若需指定壓力測試記錄輸出目錄，可於執行前設定 `PRESSURE_LOG_DIR` 環境變數。