# M-Labs Mouse

Мышь этого компьютера работает на другом компьютере через Bluetooth.

ESP32-S3 подключена к этому компьютеру по USB и для другого компьютера выглядит как
обычная Bluetooth-мышь **M-Labs Mouse 1**. Программа `mlabs-mouse` перехватывает движение,
клики и прокрутку и отправляет их на плату, а плата пересылает их по Bluetooth.

```
[этот комп] --USB--> [ESP32-S3] --Bluetooth LE (HID)--> [другой комп]
 mlabs-mouse          BleMouse                           Windows / macOS / Linux / Android / iOS
```

## Железо

ESP32-S3-DevKitC-1 (проверено на N16R8). Кабель подключается в разъём **USB**, не в **COM/UART**.

## Прошивка

Готовый файл лежит в [релизах](../../releases): `mlabs-mouse-firmware-esp32s3.bin`.

```bash
esptool --chip esp32s3 write-flash 0x0 mlabs-mouse-firmware-esp32s3.bin
```

Если плата не прошивается, зажми **BOOT**, нажми **RST**, отпусти **BOOT** и повтори.

Сборка из исходников:

```bash
arduino-cli core install esp32:esp32@4.0.0
arduino-cli compile -u -p <порт> --fqbn "esp32:esp32:esp32s3:USBMode=hwcdc,CDCOnBoot=cdc" BleMouse
```

После прошивки подключи **M-Labs Mouse 1** на другом компьютере в настройках Bluetooth.
ПИН-код не нужен.

## Программа

Готовые файлы лежат в [релизах](../../releases): `mlabs-mouse-macos-arm64`, `mlabs-mouse-macos-x86_64`
и `mlabs-mouse-windows-x64.exe`. Сборка из исходников:

```bash
cd mlabs-mouse && cargo build --release
```

| Действие | macOS | Windows |
|---|---|---|
| Переключить мышь туда и обратно | Control+Option+M или Control+Option+клик | Ctrl+Alt+M |
| Выйти | Control+Option+Q | Ctrl+Alt+Q |

Параметры:

- `--speed 1.5`: множитель скорости курсора;
- `--scroll-px 12`: сколько пикселей прокрутки трекпада дают один щелчок колеса (macOS);
- `--invert-scroll`: развернуть направление прокрутки;
- `--follow-cursor` (Windows): повторять каждое движение курсора, кто бы его ни двигал: мышь, трекпад или программа через `SetCursorPos`/`SendInput`. Включается сразу, на этом компе ничего не блокируется;
- `--port PORT`: порт платы (по умолчанию ищется по USB id Espressif);
- `--list`: показать порты;
- `--test`: без перехвата: курсор на другом компьютере описывает квадрат и делает правый клик.

**macOS:** приложению, из которого запускаешь программу (Terminal, iTerm), нужны разрешения
*System Settings → Privacy & Security → **Accessibility*** и ***Input Monitoring***. Без Input Monitoring
переключение работает только через Control+Option+клик.

## Протокол USB

Пакет из 9 байт: `0xA5, buttons, dx_lo, dx_hi, dy_lo, dy_hi, wheel, hwheel, xor(1..7)`.
Кнопки: bit0 левая, bit1 правая, bit2 средняя, bit3 назад, bit4 вперёд. dx и dy знаковые 16-битные,
wheel и hwheel знаковые 8-битные. На байт `?` плата отвечает строкой со статусом.
