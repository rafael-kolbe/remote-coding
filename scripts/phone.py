#!/usr/bin/env python3
"""Keeps the phone reachable through adb: the local way in.

On the phone, http://localhost:8084 reaches the screen daemon only while adb
connects the phone to this PC and `adb reverse` points that port at the
daemon's local socket. Wireless debugging is fragile: its port changes, it
drops when the Wi-Fi changes or the router restarts, and `adb reverse` is lost
whenever the adb server restarts. So:

- `phone.py connect` (`make phone`): one attempt, for a person at the
  terminal. Finds a phone adb already has, or one paired before that
  announces itself on the network (mDNS), and sets up the reverse.
- `phone.py watch` (`remote-coding-phone.service`, started by
  `make online`): does the same every few seconds, as the first measure
  against a drop. When a phone it had stays missing, it tells the person on
  the PC once (a desktop notification) what to check, keeps trying, and
  tells them again when the phone is back. A phone never seen since the
  start is not a drop (the person may use the domain instead): it only
  keeps looking, quietly.

Every connected device gets the reverse: the daemon still demands a paired
device and a TOTP code, so reaching the page gives nothing by itself. Only
phones paired with this PC before (`adb pair`) can connect over the network
(adb's TLS connection refuses others), and no state is kept here.
"""

from __future__ import annotations

import argparse
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable, Protocol

PORT = 8084
DATA_DIR = Path.home() / ".local/share/remote-coding"
SOCKET = DATA_DIR / "local.sock"

# The service adb announces for a phone paired before, ready to connect to
# (the pairing service, `_adb-tls-pairing._tcp`, is another one).
CONNECT_SERVICE = "_adb-tls-connect._tcp"

# Seconds between checks while the phone is there, and the longest wait
# between attempts while it is not (doubling from CHECK_EVERY).
CHECK_EVERY = 5.0
LONGEST_WAIT = 30.0
# How long the phone may be missing before the person is told: long enough
# for a router restart or a Wi-Fi hop to fix itself unnoticed.
TELL_AFTER = 60.0

LOST_TITLE = "Celular desconectado do PC"
LOST_BODY = (
    "O remote-coding não encontra o celular na rede. Confira se o celular está "
    "no mesmo Wi-Fi do PC e se a Depuração sem fio está ligada (Opções do "
    "desenvolvedor). Quando a internet voltar, ele reconecta sozinho."
)
BACK_TITLE = "Celular reconectado"
BACK_BODY = "O celular voltou: a tela do PC está de novo no app."

# For `connect`, at the terminal: what to do when no phone turns up.
NOT_FOUND = """Nenhum celular encontrado pelo adb.

- Celular e PC no mesmo Wi-Fi.
- No celular: Configurações > Opções do desenvolvedor > Depuração sem fio ligada.
- Primeira vez neste PC? Pareie antes: make install (passo do celular),
  ou por cabo USB com a Depuração USB ligada."""


class Run(Protocol):
    """Runs adb with these arguments; returns its exit code and output."""

    def __call__(self, *args: str) -> tuple[int, str]: ...


def adb_runner(adb: str) -> Run:
    """The real adb. A hung adb (a phone half-gone) must not hang the loop."""

    def run(*args: str) -> tuple[int, str]:
        try:
            done = subprocess.run(
                [adb, *args], capture_output=True, text=True, timeout=20, check=False
            )
        except subprocess.TimeoutExpired:
            return 124, "timed out"
        return done.returncode, done.stdout + done.stderr

    return run


def devices(run: Run) -> dict[str, str]:
    """Serial → state ("device", "offline", "unauthorized", …) of what adb has."""
    code, out = run("devices")
    if code != 0:
        return {}
    found = {}
    for line in out.splitlines():
        parts = line.split()
        # The header ("List of devices attached") and daemon chatter have no
        # tab-separated state after a serial.
        if len(parts) >= 2 and "\t" in line and not line.startswith("*"):
            found[parts[0]] = parts[1]
    return found


def announced(run: Run) -> list[str]:
    """`ip:port` of the phones paired before that announce themselves now."""
    code, out = run("mdns", "services")
    if code != 0:
        return []
    return [
        parts[2]
        for parts in (line.split() for line in out.splitlines())
        if len(parts) >= 3 and parts[1].rstrip(".") == CONNECT_SERVICE
    ]


def is_network(serial: str) -> bool:
    """A wireless connection (`ip:port`, or adb's mDNS name), not a USB one."""
    return ":" in serial or CONNECT_SERVICE in serial


def reverse_is_set(run: Run, serial: str) -> bool:
    code, out = run("-s", serial, "reverse", "--list")
    return code == 0 and f"tcp:{PORT}" in out


def set_reverse(run: Run, serial: str, socket: Path) -> bool:
    code, _ = run("-s", serial, "reverse", f"tcp:{PORT}", f"localfilesystem:{socket}")
    return code == 0


def attempt(run: Run, socket: Path) -> list[str]:
    """One pass: the phones reachable now, each with the reverse in place.

    Drops wireless entries adb holds as offline (an old address after the
    Wi-Fi changed), connects to what announces itself, then sets the reverse
    where it is missing."""
    present = devices(run)
    for serial, state in present.items():
        if state == "offline" and is_network(serial):
            run("disconnect", serial)
    ready = [serial for serial, state in present.items() if state == "device"]
    if not ready:
        for address in announced(run):
            run("connect", address)
        ready = [serial for serial, state in devices(run).items() if state == "device"]
    return [
        serial
        for serial in ready
        if reverse_is_set(run, serial) or set_reverse(run, serial, socket)
    ]


def desktop_notifier() -> Callable[[str, str], None]:
    """A desktop notification when notify-send exists; the journal always."""
    notify_send = shutil.which("notify-send")

    def notify(title: str, body: str) -> None:
        print(f"{title}: {body}", flush=True)
        if notify_send is not None:
            subprocess.run(
                [notify_send, "--app-name=remote-coding", title, body],
                capture_output=True,
                timeout=10,
                check=False,
            )

    return notify


@dataclass
class Watcher:
    """The loop of `watch`, one `tick` at a time, with time and the outside
    world handed in so tests can drive it."""

    run: Run
    socket: Path
    notify: Callable[[str, str], None]
    now: Callable[[], float] = time.monotonic
    log: Callable[[str], None] = lambda line: print(line, flush=True)
    missing_since: float | None = None
    # Whether a phone was there since the start: only losing one is told.
    seen: bool = False
    told: bool = False
    wait: float = CHECK_EVERY
    connected: list[str] = field(default_factory=list)

    def tick(self) -> float:
        """Checks once; returns how long to wait before the next check."""
        self.connected = attempt(self.run, self.socket)
        if self.connected:
            self.seen = True
            if self.missing_since is not None:
                self.log(f"phone back: {', '.join(self.connected)}")
            if self.told:
                self.notify(BACK_TITLE, BACK_BODY)
            self.missing_since = None
            self.told = False
            self.wait = CHECK_EVERY
            return CHECK_EVERY
        if self.missing_since is None:
            self.missing_since = self.now()
            self.log("phone missing: looking for it on the network")
        if self.seen and not self.told and self.now() - self.missing_since >= TELL_AFTER:
            self.notify(LOST_TITLE, LOST_BODY)
            self.told = True
        wait = self.wait
        self.wait = min(LONGEST_WAIT, self.wait * 2)
        return wait


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=["connect", "watch"])
    parser.add_argument("--adb", default=shutil.which("adb"), help="the adb binary")
    parser.add_argument("--socket", type=Path, default=SOCKET, help="the daemon's local socket")
    args = parser.parse_args(argv)
    if args.adb is None:
        print("adb não está instalado (make install mostra como instalar).", file=sys.stderr)
        return 1
    run = adb_runner(args.adb)

    if args.command == "connect":
        phones = attempt(run, args.socket)
        if not phones:
            print(NOT_FOUND, file=sys.stderr)
            return 1
        for serial in phones:
            print(f"{serial}: http://localhost:{PORT} no celular leva a este PC.")
        return 0

    watcher = Watcher(run=run, socket=args.socket, notify=desktop_notifier())
    try:
        while True:
            time.sleep(watcher.tick())
    except KeyboardInterrupt:
        return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
