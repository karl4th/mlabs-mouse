// M-Labs Mouse 1: ESP32-S3 USB -> BLE mouse bridge.
// Host (Mac) sends binary packets over USB serial, ESP32 forwards them as a BLE HID mouse.
//
// Packet (9 bytes): 0xA5, buttons, dx_lo, dx_hi, dy_lo, dy_hi, wheel(int8), hwheel(int8), checksum
//   checksum = XOR of bytes 1..7
// buttons: bit0 left, bit1 right, bit2 middle, bit3 back, bit4 forward
//
// Board settings: USB Mode = Hardware CDC and JTAG, USB CDC On Boot = Enabled.

#include <Arduino.h>
#include <BLE.h>
#include <hid/HIDTypes.h>

static const char* DEVICE_NAME = "M-Labs Mouse 1";
static const uint8_t REPORT_ID = 1;
static const uint32_t SEND_INTERVAL_MS = 8;

static const uint8_t reportMap[] = {
  0x05, 0x01,        // Usage Page (Generic Desktop)
  0x09, 0x02,        // Usage (Mouse)
  0xA1, 0x01,        // Collection (Application)
  0x85, REPORT_ID,   //   Report ID
  0x09, 0x01,        //   Usage (Pointer)
  0xA1, 0x00,        //   Collection (Physical)
  // 5 buttons
  0x05, 0x09,        //     Usage Page (Buttons)
  0x19, 0x01,        //     Usage Minimum (1)
  0x29, 0x05,        //     Usage Maximum (5)
  0x15, 0x00,        //     Logical Minimum (0)
  0x25, 0x01,        //     Logical Maximum (1)
  0x95, 0x05,        //     Report Count (5)
  0x75, 0x01,        //     Report Size (1)
  0x81, 0x02,        //     Input (Data, Var, Abs)
  0x95, 0x01,        //     Report Count (1)
  0x75, 0x03,        //     Report Size (3)
  0x81, 0x03,        //     Input (Const) padding
  // X, Y: int16
  0x05, 0x01,        //     Usage Page (Generic Desktop)
  0x09, 0x30,        //     Usage (X)
  0x09, 0x31,        //     Usage (Y)
  0x16, 0x01, 0x80,  //     Logical Minimum (-32767)
  0x26, 0xFF, 0x7F,  //     Logical Maximum (32767)
  0x75, 0x10,        //     Report Size (16)
  0x95, 0x02,        //     Report Count (2)
  0x81, 0x06,        //     Input (Data, Var, Rel)
  // Wheel: int8
  0x09, 0x38,        //     Usage (Wheel)
  0x15, 0x81,        //     Logical Minimum (-127)
  0x25, 0x7F,        //     Logical Maximum (127)
  0x75, 0x08,        //     Report Size (8)
  0x95, 0x01,        //     Report Count (1)
  0x81, 0x06,        //     Input (Data, Var, Rel)
  // Horizontal wheel (AC Pan): int8
  0x05, 0x0C,        //     Usage Page (Consumer)
  0x0A, 0x38, 0x02,  //     Usage (AC Pan)
  0x15, 0x81,        //     Logical Minimum (-127)
  0x25, 0x7F,        //     Logical Maximum (127)
  0x75, 0x08,        //     Report Size (8)
  0x95, 0x01,        //     Report Count (1)
  0x81, 0x06,        //     Input (Data, Var, Rel)
  0xC0,              //   End Collection
  0xC0               // End Collection
};

static BLECharacteristic input;
static volatile bool connected = false;

// Pending state (accumulated between BLE reports)
static uint8_t curButtons = 0;      // buttons already reported
static int32_t accX = 0, accY = 0, accWheel = 0, accPan = 0;
static uint32_t lastSend = 0;

static int16_t clamp16(int32_t v) {
  if (v > 32767) return 32767;
  if (v < -32767) return -32767;
  return (int16_t)v;
}
static int8_t clamp8(int32_t v) {
  if (v > 127) return 127;
  if (v < -127) return -127;
  return (int8_t)v;
}

// Send one report with current buttons and as much accumulated motion as fits.
static bool sendReport() {
  if (!connected) {
    accX = accY = accWheel = accPan = 0;
    return false;
  }
  int16_t x = clamp16(accX), y = clamp16(accY);
  int8_t w = clamp8(accWheel), p = clamp8(accPan);
  uint8_t r[7] = {
    curButtons,
    (uint8_t)(x & 0xFF), (uint8_t)((x >> 8) & 0xFF),
    (uint8_t)(y & 0xFF), (uint8_t)((y >> 8) & 0xFF),
    (uint8_t)w, (uint8_t)p
  };
  input.setValue(r, sizeof(r));
  if (!input.notify()) return false;  // keep accumulating, retry later
  accX -= x; accY -= y; accWheel -= w; accPan -= p;
  lastSend = millis();
  return true;
}

static void handlePacket(const uint8_t* b) {
  uint8_t buttons = b[1] & 0x1F;
  int16_t dx = (int16_t)(b[2] | (b[3] << 8));
  int16_t dy = (int16_t)(b[4] | (b[5] << 8));
  int8_t wheel = (int8_t)b[6];
  int8_t pan = (int8_t)b[7];

  if (buttons != curButtons) {
    // Flush motion that happened before the button change, then report the change immediately.
    if (accX || accY || accWheel || accPan) sendReport();
    accX += dx; accY += dy; accWheel += wheel; accPan += pan;
    curButtons = buttons;
    sendReport();
    return;
  }
  accX += dx; accY += dy; accWheel += wheel; accPan += pan;
}

void setup() {
  Serial.begin(115200);
  Serial.setRxBufferSize(4096);

  BTStatus st = BLE.begin(DEVICE_NAME);
  if (!st) {
    while (true) {
      Serial.printf("# BLE init failed: %s\n", st.toString());
      delay(2000);
    }
  }
  BLE.setPower(9);  // dBm

  // HID needs an encrypted link: "Just Works" pairing with bonding.
  BLESecurity sec = BLE.getSecurity();
  sec.setIOCapability(BLEIOCapability::NoInputNoOutput);
  sec.setAuthenticationMode(true, false, true);
  sec.onAuthenticationComplete([](const BLEConnInfo &conn, bool ok) {
    Serial.printf("# BLE pairing %s (bonded=%d)\n", ok ? "ok" : "FAILED", conn.isBonded());
  });

  BLEServer server = BLE.createServer();
  server.onConnect([](BLEServer s, const BLEConnInfo &conn) {
    connected = true;
    // Short connection interval (7.5-15 ms) for low latency.
    BLEConnParams p{6, 12, 0, 200};
    s.updateConnParams(conn.getHandle(), p);
    Serial.printf("# BLE connected: %s\n", conn.getAddress().toString().c_str());
  });
  server.onDisconnect([](BLEServer, const BLEConnInfo &, uint8_t reason) {
    connected = false;
    Serial.printf("# BLE disconnected (reason 0x%02X), advertising\n", reason);
    BLE.startAdvertising();
  });

  BLEHIDDevice hid(server);
  hid.manufacturer("M-Labs");
  hid.pnp(0x02, 0x303A, 0x8001, 0x0100);
  hid.hidInfo(0x00, 0x02);  // normally connectable
  hid.reportMap(reportMap, sizeof(reportMap));
  hid.setBatteryLevel(100);
  input = hid.inputReport(REPORT_ID);

  BTStatus ss = server.start();
  Serial.printf("# server.start: %s\n", ss.toString());

  BLEAdvertising adv = BLE.getAdvertising();
  adv.setAppearance(BLE_APPEARANCE_HID_MOUSE);
  adv.addServiceUUID(hid.hidService().getUUID());
  adv.setName(DEVICE_NAME);
  adv.setScanResponse(true);
  BTStatus as = adv.start();
  Serial.printf("# adv.start: %s, addr %s\n", as.toString(), BLE.getAddress().toString().c_str());

  Serial.println("# M-Labs Mouse 1 ready, advertising");
}

void loop() {
  // Parse incoming packets, resyncing on the 0xA5 sync byte.
  static uint8_t buf[9];
  static uint8_t pos = 0;
  while (Serial.available()) {
    uint8_t c = Serial.read();
    if (pos == 0) {
      if (c == 0xA5) buf[pos++] = c;
      else if (c == '?') Serial.printf("# status: %s, advertising=%d\n", connected ? "connected" : "waiting", BLE.getAdvertising().isAdvertising());
      continue;
    }
    buf[pos++] = c;
    if (pos == 9) {
      uint8_t cs = 0;
      for (int i = 1; i < 8; i++) cs ^= buf[i];
      if (cs == buf[8]) handlePacket(buf);
      pos = 0;
    }
  }

  if ((accX || accY || accWheel || accPan) && millis() - lastSend >= SEND_INTERVAL_MS) {
    sendReport();
  }
  delay(1);
}
