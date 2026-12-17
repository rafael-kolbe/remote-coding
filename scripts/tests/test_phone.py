"""Tests for scripts/phone.py: finding the phone again through adb and
telling the person when it stays gone. A fake adb stands in for the real
one; no phone, network or adb server is touched."""

import importlib.util
import sys
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent

spec = importlib.util.spec_from_file_location("phone", SCRIPTS / "phone.py")
phone = importlib.util.module_from_spec(spec)
# Registered first: dataclasses look their module up while the class is made.
sys.modules["phone"] = phone
spec.loader.exec_module(phone)

SOCKET = Path("/data/local.sock")
WIRELESS = "192.168.0.20:41234"
MDNS_NAME = "adb-R5CR10ABC-xyz._adb-tls-connect._tcp"


class FakeAdb:
    """What adb would say: devices it holds, phones announced on the network
    (address → the serial `adb connect` gives), and reverses set per device.
    Records every call."""

    def __init__(self) -> None:
        self.held: dict[str, str] = {}
        self.network: dict[str, str] = {}
        self.reverses: dict[str, str] = {}
        self.calls: list[tuple[str, ...]] = []
        self.reverse_fails = False

    def __call__(self, *args: str) -> tuple[int, str]:
        self.calls.append(args)
        match args:
            case ("devices",):
                rows = "".join(f"{serial}\t{state}\n" for serial, state in self.held.items())
                return 0, f"List of devices attached\n{rows}\n"
            case ("mdns", "services"):
                rows = "".join(
                    f"adb-x\t{phone.CONNECT_SERVICE}.\t{address}\n" for address in self.network
                )
                return 0, f"List of discovered mdns services\n{rows}"
            case ("connect", address):
                if address in self.network:
                    self.held[self.network[address]] = "device"
                    return 0, f"connected to {address}\n"
                return 1, f"failed to connect to {address}\n"
            case ("disconnect", serial):
                self.held.pop(serial, None)
                self.reverses.pop(serial, None)
                return 0, f"disconnected {serial}\n"
            case ("-s", serial, "reverse", "--list"):
                target = self.reverses.get(serial)
                return 0, f"UsbFfs tcp:8084 {target}\n" if target else ""
            case ("-s", serial, "reverse", local, target):
                if self.reverse_fails:
                    return 1, "error: closed\n"
                assert local == "tcp:8084"
                self.reverses[serial] = target
                return 0, ""
        raise AssertionError(f"unexpected adb call {args}")

    def lose_phone(self) -> None:
        """The Wi-Fi went away: adb keeps a dead entry, nothing announces."""
        for serial in self.held:
            self.held[serial] = "offline"
        self.reverses.clear()
        self.network.clear()


class AttemptTest(unittest.TestCase):
    def test_sets_the_reverse_on_a_phone_adb_already_has(self):
        adb = FakeAdb()
        adb.held["USB123"] = "device"
        self.assertEqual(phone.attempt(adb, SOCKET), ["USB123"])
        self.assertEqual(adb.reverses["USB123"], f"localfilesystem:{SOCKET}")
        self.assertNotIn(("mdns", "services"), adb.calls, "no search while a phone is there")

    def test_leaves_a_reverse_that_is_already_set(self):
        adb = FakeAdb()
        adb.held["USB123"] = "device"
        adb.reverses["USB123"] = "localfilesystem:/elsewhere"
        phone.attempt(adb, SOCKET)
        self.assertFalse(any(call[2:3] == ("reverse",) and len(call) == 5 for call in adb.calls))

    def test_finds_a_paired_phone_on_the_network_when_adb_has_none(self):
        adb = FakeAdb()
        adb.network[WIRELESS] = WIRELESS
        self.assertEqual(phone.attempt(adb, SOCKET), [WIRELESS])
        self.assertIn(("connect", WIRELESS), adb.calls)
        self.assertIn(WIRELESS, adb.reverses)

    def test_drops_a_stale_wireless_entry_and_reconnects_at_the_new_port(self):
        adb = FakeAdb()
        adb.held[WIRELESS] = "offline"
        adb.network["192.168.0.20:39999"] = "192.168.0.20:39999"
        self.assertEqual(phone.attempt(adb, SOCKET), ["192.168.0.20:39999"])
        self.assertIn(("disconnect", WIRELESS), adb.calls)

    def test_never_disconnects_an_offline_usb_phone(self):
        adb = FakeAdb()
        adb.held["USB123"] = "offline"
        self.assertEqual(phone.attempt(adb, SOCKET), [])
        self.assertNotIn(("disconnect", "USB123"), adb.calls)

    def test_an_unauthorized_phone_does_not_count(self):
        adb = FakeAdb()
        adb.held["USB123"] = "unauthorized"
        self.assertEqual(phone.attempt(adb, SOCKET), [])

    def test_a_phone_whose_reverse_fails_does_not_count(self):
        adb = FakeAdb()
        adb.held[MDNS_NAME] = "device"
        adb.reverse_fails = True
        self.assertEqual(phone.attempt(adb, SOCKET), [])

    def test_nothing_anywhere(self):
        self.assertEqual(phone.attempt(FakeAdb(), SOCKET), [])

    def test_adb_failing_reads_as_no_phone(self):
        self.assertEqual(phone.attempt(lambda *args: (1, "error"), SOCKET), [])


class ParsingTest(unittest.TestCase):
    def test_devices_ignores_the_header_and_daemon_chatter(self):
        out = (
            "* daemon not running; starting now at tcp:5037\n"
            "* daemon started successfully\n"
            "List of devices attached\n"
            f"{MDNS_NAME}\tdevice\n\n"
        )
        self.assertEqual(phone.devices(lambda *args: (0, out)), {MDNS_NAME: "device"})

    def test_announced_keeps_only_phones_ready_to_connect(self):
        out = (
            "List of discovered mdns services\n"
            "adb-A\t_adb-tls-pairing._tcp.\t192.168.0.20:37000\n"
            "adb-A\t_adb-tls-connect._tcp.\t192.168.0.20:41234\n"
        )
        self.assertEqual(phone.announced(lambda *args: (0, out)), [WIRELESS])

    def test_wireless_or_usb(self):
        self.assertTrue(phone.is_network(WIRELESS))
        self.assertTrue(phone.is_network(MDNS_NAME))
        self.assertFalse(phone.is_network("R5CR10ABC"))


class Clock:
    def __init__(self) -> None:
        self.time = 0.0

    def __call__(self) -> float:
        return self.time


class WatcherTest(unittest.TestCase):
    def setUp(self) -> None:
        self.adb = FakeAdb()
        self.adb.network[WIRELESS] = WIRELESS
        self.clock = Clock()
        self.told: list[str] = []
        self.watcher = phone.Watcher(
            run=self.adb,
            socket=SOCKET,
            notify=lambda title, body: self.told.append(title),
            now=self.clock,
            log=lambda line: None,
        )

    def run_for(self, seconds: float) -> None:
        end = self.clock.time + seconds
        while self.clock.time < end:
            self.clock.time += self.watcher.tick()

    def test_a_short_drop_fixes_itself_without_telling_anyone(self):
        self.run_for(20)
        self.adb.lose_phone()
        self.run_for(20)
        self.adb.network["192.168.0.20:39999"] = "192.168.0.20:39999"
        self.run_for(20)
        self.assertEqual(self.told, [])
        self.assertEqual(self.watcher.connected, ["192.168.0.20:39999"])

    def test_a_long_drop_is_told_once_then_the_return(self):
        self.run_for(10)
        self.adb.lose_phone()
        self.run_for(10 * 60)
        self.assertEqual(self.told, [phone.LOST_TITLE], "told once, not on every attempt")
        self.adb.network[WIRELESS] = WIRELESS
        self.run_for(phone.LONGEST_WAIT + 1)
        self.assertEqual(self.told, [phone.LOST_TITLE, phone.BACK_TITLE])
        self.assertIn(WIRELESS, self.adb.reverses)

    def test_a_phone_never_seen_is_looked_for_quietly(self):
        self.adb.network.clear()
        self.run_for(10 * 60)
        self.assertEqual(self.told, [], "using the domain instead is not a drop")
        self.adb.network[WIRELESS] = WIRELESS
        self.run_for(phone.LONGEST_WAIT + 1)
        self.assertEqual(self.told, [], "nothing was lost, so nothing comes back")
        self.assertEqual(self.watcher.connected, [WIRELESS])

    def test_keeps_trying_but_no_faster_than_the_longest_wait(self):
        self.adb.network.clear()
        waits = [self.watcher.tick() for _ in range(8)]
        self.assertEqual(waits[:3], [phone.CHECK_EVERY, phone.CHECK_EVERY * 2, phone.CHECK_EVERY * 4])
        self.assertEqual(max(waits), phone.LONGEST_WAIT)

    def test_after_a_return_it_checks_often_again(self):
        self.adb.network.clear()
        for _ in range(6):
            self.watcher.tick()
        self.adb.network[WIRELESS] = WIRELESS
        self.assertEqual(self.watcher.tick(), phone.CHECK_EVERY)
        self.adb.lose_phone()
        self.assertEqual(self.watcher.tick(), phone.CHECK_EVERY, "backoff starts over")

    def test_adb_restarting_loses_the_reverse_and_it_comes_back(self):
        self.run_for(10)
        self.adb.reverses.clear()
        self.run_for(phone.CHECK_EVERY)
        self.assertIn(WIRELESS, self.adb.reverses)
        self.assertEqual(self.told, [])


if __name__ == "__main__":
    unittest.main()
