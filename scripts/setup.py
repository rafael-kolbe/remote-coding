#!/usr/bin/env python3
"""The guided install (`make install`): from a fresh clone to the phone
showing this PC's screen, through the local way (adb).

It is the person's own PC, so:

1. It first checks the system and changes nothing: what is missing and how
   to fix it.
2. Each change is asked for, one at a time; nothing runs `sudo` without a
   yes. What touches the system's permissions (the `docker` group, the
   switch to an Xorg session) is only explained, never done.
3. It can run again at any time: each step looks first and skips what is
   already done.
4. Automation fails on what it cannot know (a phone brand, a router that
   hides devices from each other, a distribution's quirk): then every step
   shows how to do it by hand, and goes on once the person says it is done
   and the result checks out.

The way in through a domain (Cloudflare) is offered at the end and left to
docs/cloudflare-access.md. Text for the person is in Portuguese, like the
phone's app.
"""

from __future__ import annotations

import importlib.util
import os
import platform
import re
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

ROOT = Path(__file__).resolve().parent.parent
DATA_DIR = Path.home() / ".local/share/remote-coding"
UNIT_DIR = Path.home() / ".config/systemd/user"
REMOTE_CONTROL_UNIT = UNIT_DIR / "claude-remote-control.service"
CHAT_UNIT = UNIT_DIR / "remote-coding-chat.service"
WHISPER_PYTHON = Path.home() / ".local/share/remote-coding-whisper/bin/python"
CONTAINER = "remote-coding"

# `env_file` with `required: false` in docker-compose.yml.
COMPOSE_MINIMUM = (2, 24)

# Building the image (Rust and Node) needs room.
FREE_GB_NEEDED = 5

# adb's package on each package manager, and how to install with it.
PACKAGE_MANAGERS = {
    "apt-get": (["sudo", "apt-get", "install", "-y"], {"adb": "adb", "make": "make"}),
    "dnf": (["sudo", "dnf", "install", "-y"], {"adb": "android-tools", "make": "make"}),
    "pacman": (["sudo", "pacman", "-S", "--needed"], {"adb": "android-tools", "make": "make"}),
    "zypper": (["sudo", "zypper", "install", "-y"], {"adb": "android-tools", "make": "make"}),
}


def load_phone():
    """scripts/phone.py, shared rather than repeated: finding the phone."""
    spec = importlib.util.spec_from_file_location("phone", Path(__file__).with_name("phone.py"))
    module = importlib.util.module_from_spec(spec)
    sys.modules["phone"] = module
    spec.loader.exec_module(module)
    return module


phone = load_phone()


class System:
    """Everything the install reads from or does to the machine, and every
    word with the person: one place, so tests swap in a fake."""

    def env(self, name: str) -> str | None:
        return os.environ.get(name)

    def which(self, program: str) -> str | None:
        return shutil.which(program)

    def kernel(self) -> str:
        return platform.system()

    def exists(self, path: Path) -> bool:
        return path.exists()

    def read(self, path: Path) -> str:
        return path.read_text()

    def free_gb(self, path: Path) -> float:
        return shutil.disk_usage(path).free / 1e9

    def run(self, *command: str) -> tuple[int, str]:
        """Runs quietly and returns the exit code and output."""
        try:
            done = subprocess.run(
                command, capture_output=True, text=True, timeout=60, check=False, cwd=ROOT
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            return 127, str(error)
        return done.returncode, done.stdout + done.stderr

    def interactive(self, *command: str) -> int:
        """Runs attached to the terminal: sudo's password, QR codes, build output."""
        print(f"\n  $ {' '.join(command)}\n", flush=True)
        return subprocess.run(command, cwd=ROOT, check=False).returncode

    def say(self, text: str = "") -> None:
        print(text, flush=True)

    def ask(self, question: str, default: bool = True) -> bool:
        hint = "S/n" if default else "s/N"
        while True:
            answer = input(f"{question} [{hint}] ").strip().lower()
            if not answer:
                return default
            if answer in ("s", "sim", "y", "yes"):
                return True
            if answer in ("n", "nao", "não", "no"):
                return False

    def choose(self, question: str, options: list[str]) -> int:
        """One of `options` by its number; returns its index."""
        for number, option in enumerate(options, 1):
            print(f"  {number}. {option}")
        while True:
            answer = input(f"{question} [1-{len(options)}] ").strip()
            if answer.isdigit() and 1 <= int(answer) <= len(options):
                return int(answer) - 1

    def text(self, question: str, default: str = "") -> str:
        suffix = f" [{default}]" if default else ""
        return input(f"{question}{suffix}: ").strip() or default

    def sleep(self, seconds: float) -> None:
        time.sleep(seconds)


# ---------------------------------------------------------------------------
# 1. Checks: read only.


@dataclass
class Check:
    """One requirement: met or not, and what to do about it."""

    name: str
    ok: bool
    detail: str = ""
    fix: str = ""
    # Installable on the person's yes: the package's key in PACKAGE_MANAGERS.
    package: str | None = None
    # Without it, nothing further can work: the install stops after the list.
    blocks: bool = True


def version(text: str) -> tuple[int, ...] | None:
    match = re.search(r"(\d+)\.(\d+)(?:\.(\d+))?", text)
    return None if match is None else tuple(int(part) for part in match.groups() if part)


def check_linux(system: System) -> Check:
    kernel = system.kernel()
    return Check(
        "Linux",
        kernel == "Linux",
        kernel,
        "O remote-coding só funciona no Linux (macOS e Windows ainda não).",
    )


def check_x11(system: System) -> Check:
    session = (system.env("XDG_SESSION_TYPE") or "").lower()
    display = system.env("DISPLAY")
    if session == "wayland":
        return Check(
            "Sessão X11",
            False,
            "a sessão atual é Wayland",
            "A captura de tela e o mouse usam o X11, e o Wayland ainda não é suportado. "
            "Saia da sessão (logout) e, na tela de login, antes de digitar a senha, clique "
            "na engrenagem no canto da tela e escolha \"Ubuntu on Xorg\" (ou \"GNOME on "
            "Xorg\"). Depois rode make install de novo.",
        )
    if not display:
        return Check(
            "Sessão X11",
            False,
            "sem DISPLAY",
            "Rode o make install num terminal aberto dentro da área de trabalho, não por "
            "SSH nem numa sessão de texto.",
        )
    return Check("Sessão X11", True, f"{session or 'x11'}, DISPLAY={display}")


def check_xauthority(system: System) -> Check:
    cookie = system.env("XAUTHORITY") or str(Path.home() / ".Xauthority")
    return Check(
        "Cookie do X",
        system.exists(Path(cookie)),
        cookie,
        "O container precisa do cookie do X para ver a tela. Ele existe numa sessão "
        "gráfica normal; confira se o terminal está dentro da área de trabalho.",
    )


def check_docker(system: System) -> Check:
    if system.which("docker") is None:
        return Check(
            "Docker",
            False,
            "não instalado",
            "Instale o Docker Engine pelo guia oficial da sua distribuição: "
            "https://docs.docker.com/engine/install/",
        )
    code, out = system.run("docker", "info", "--format", "{{.ServerVersion}}")
    if code != 0 and "permission denied" in out.lower():
        return Check(
            "Docker",
            False,
            "sem permissão para usar o Docker",
            "Seu usuário precisa estar no grupo docker. Isso dá a ele o mesmo poder do "
            "root sobre o Docker, então decida você: sudo usermod -aG docker $USER, e "
            "depois saia e entre de novo na sessão.",
        )
    if code != 0:
        return Check(
            "Docker",
            False,
            "o serviço não responde",
            "Ligue o serviço do Docker: sudo systemctl enable --now docker",
        )
    return Check("Docker", True, out.strip())


def check_compose(system: System) -> Check:
    code, out = system.run("docker", "compose", "version", "--short")
    found = version(out) if code == 0 else None
    needed = ".".join(map(str, COMPOSE_MINIMUM))
    if found is None:
        return Check(
            "Docker Compose",
            False,
            "não encontrado",
            "Instale o plugin docker compose (pacote docker-compose-plugin no guia oficial).",
        )
    return Check(
        "Docker Compose",
        found[:2] >= COMPOSE_MINIMUM,
        ".".join(map(str, found)),
        f"É preciso o Compose {needed} ou mais novo: atualize o Docker pelo guia oficial.",
    )


def check_systemd(system: System) -> Check:
    code, out = system.run("systemctl", "--user", "is-system-running")
    state = out.strip()
    # "degraded" is a unit failing somewhere else: user units still run.
    return Check(
        "systemd de usuário",
        state in ("running", "degraded") or (code == 0 and bool(state)),
        state or "indisponível",
        "O liga/desliga usa serviços do systemd de usuário, que vêm em toda distribuição "
        "comum (Ubuntu, Fedora, Debian, Arch).",
    )


def check_program(system: System, name: str, package: str, fix: str) -> Check:
    path = system.which(name)
    return Check(name, path is not None, path or "não instalado", fix, package=package)


def check_claude(system: System) -> Check:
    if system.which("claude") is None:
        return Check(
            "Claude Code",
            False,
            "não instalado",
            "Instale o Claude Code e entre na sua conta (https://code.claude.com/docs): "
            "o chat do app conversa com ele, neste PC.",
        )
    code, out = system.run("claude", "--version")
    return Check("Claude Code", code == 0, out.strip().splitlines()[0] if out.strip() else "")


def check_disk(system: System) -> Check:
    free = system.free_gb(Path.home())
    return Check(
        "Espaço em disco",
        free >= FREE_GB_NEEDED,
        f"{free:.0f} GB livres",
        f"Montar a imagem precisa de uns {FREE_GB_NEEDED} GB livres.",
        blocks=False,
    )


def checks(system: System, android: bool = True) -> list[Check]:
    """Every requirement; adb only for an Android phone (the local way)."""
    found = [check_linux(system)]
    if not found[0].ok:
        return found
    return found + [
        check_x11(system),
        check_xauthority(system),
        check_docker(system),
        check_compose(system),
        check_systemd(system),
        check_program(system, "make", "make", "O make roda os comandos do projeto."),
        check_claude(system),
        *(
            [
                check_program(
                    system,
                    "adb",
                    "adb",
                    "O adb liga o celular ao PC (o caminho local, sem domínio).",
                )
            ]
            if android
            else []
        ),
        check_disk(system),
    ]


def report(system: System, found: list[Check]) -> None:
    for check in found:
        mark = "✅" if check.ok else ("❌" if check.blocks else "⚠️ ")
        system.say(f"  {mark} {check.name}: {check.detail}")
    for check in found:
        if not check.ok and check.fix:
            system.say(f"\n  {check.name}: {check.fix}")


def package_manager(system: System) -> str | None:
    return next((name for name in PACKAGE_MANAGERS if system.which(name)), None)


def offer_installs(system: System, found: list[Check]) -> None:
    """Installs what a package manager can, each on the person's yes."""
    manager = package_manager(system)
    for check in found:
        if check.ok or check.package is None:
            continue
        if manager is None:
            system.say(f"\n  Instale {check.name} pelo gerenciador de pacotes da sua distribuição.")
            continue
        command, names = PACKAGE_MANAGERS[manager]
        full = [*command, names[check.package]]
        if system.ask(f"\nInstalar {check.name} agora com `{' '.join(full)}`? (pede a senha do sudo)"):
            if system.interactive(*full) == 0 and system.which(check.name) is not None:
                check.ok = True
                check.detail = "instalado agora"


# ---------------------------------------------------------------------------
# 3. Setting up. Each step: is it done already; the automatic way; the way by
# hand when that fails, checked by `done` once the person says it is ready.


@dataclass
class Step:
    name: str
    done: Callable[[System], bool]
    auto: Callable[[System], bool]
    manual: str
    # Said before the automatic way, when the step is not done yet.
    intro: str = ""
    # Asked before the automatic way; None runs it without asking.
    consent: str | None = None
    # When the person says no to `consent`: "manual" shows the way by hand
    # (they may prefer it), "skip" goes on without it (an extra).
    on_decline: str = "manual"
    # Said when the step is skipped: how to do it later.
    later: str = ""


DONE_BY_HAND = "Fiz à mão, pode conferir"
TRY_AGAIN = "Tentar o automático de novo"
STOP = "Parar aqui (rode make install depois para continuar)"


def run_step(system: System, step: Step) -> bool:
    if step.done(system):
        system.say(f"  ✅ {step.name}: já feito.")
        return True
    if step.intro:
        system.say(f"\n{step.intro}")
    if step.consent is None or system.ask(step.consent):
        if step.auto(system) and step.done(system):
            system.say(f"  ✅ {step.name}.")
            return True
        system.say(f"\n  ⚠️  {step.name}: não deu certo do jeito automático.")
    elif step.on_decline == "skip":
        system.say(f"  {step.name}: pulado. {step.later}".rstrip())
        return True
    while True:
        system.say(f"\nComo fazer à mão ({step.name}):\n{step.manual}\n")
        choice = system.choose("E agora?", [DONE_BY_HAND, TRY_AGAIN, STOP])
        if choice == 0:
            if step.done(system):
                system.say(f"  ✅ {step.name}.")
                return True
            system.say("  Ainda não está pronto: confira os passos acima.")
        elif choice == 1:
            if step.auto(system) and step.done(system):
                system.say(f"  ✅ {step.name}.")
                return True
            system.say(f"  ⚠️  {step.name}: de novo não deu certo.")
        else:
            return False


def make(system: System, *args: str) -> bool:
    return system.interactive("make", *args) == 0


def container_running(system: System) -> bool:
    code, out = system.run("docker", "inspect", "-f", "{{.State.Running}}", CONTAINER)
    return code == 0 and out.strip() == "true"


CONTAINER_STEP = Step(
    "Container ligado",
    done=container_running,
    auto=lambda system: make(system, "up"),
    intro="O container guarda a captura de tela, o mouse, o teclado e o app do celular. "
    "Na primeira vez ele baixa a imagem pronta desta versão (uns 100 MB); se não houver "
    "uma publicada, monta aqui mesmo, o que leva alguns minutos.",
    consent="Baixar a imagem e ligar o container agora?",
    manual=f"""  Num terminal da área de trabalho, na pasta {ROOT}:
    make up
  Se der erro, a mensagem diz o que falta (o mais comum: Docker sem
  permissão, sem internet, ou pouco espaço em disco). Para montar a imagem
  aqui em vez de baixar: make up BUILD=1. Confira com:
    docker ps --filter name={CONTAINER}""",
)


def installed_workdir(system: System) -> str | None:
    """Where Remote Control opens sessions, when it is switched on (an
    install before version 2 always had it)."""
    if not system.exists(REMOTE_CONTROL_UNIT):
        return None
    match = re.search(r"^WorkingDirectory=(.+)$", system.read(REMOTE_CONTROL_UNIT), re.M)
    return None if match is None else match.group(1)


def services_installed(system: System) -> bool:
    """Whether `make service-install` ran here, in this version or before it
    (when it installed Remote Control instead of the chat)."""
    return system.exists(CHAT_UNIT) or system.exists(REMOTE_CONTROL_UNIT)


CHAT_PRIVACY = """O chat do app (💬) conversa com o Claude Code deste PC, na pasta que você
escolher no celular, com a sua conta: o que você digita ou fala nele vai para
a Anthropic, como em qualquer conversa do Claude Code. O microfone usa o
reconhecimento de voz do Chrome: o áudio passa pelo Google."""

SERVICES_STEP = Step(
    "Serviços do liga/desliga",
    done=lambda system: system.exists(CHAT_UNIT),
    auto=lambda system: make(system, "service-install"),
    intro=CHAT_PRIVACY,
    consent="Instalar os serviços (o chat do app e o vigia do celular) agora?",
    manual=f"""  Na pasta {ROOT}:
    make service-install
  Confira com: make service-status""",
)


def mcp_registered(system: System) -> bool:
    return system.run("claude", "mcp", "get", "desktop")[0] == 0


PRIVACY = """As ferramentas de desktop (print da tela, clique, teclado) entram no Claude Code
de todas as pastas, e só funcionam enquanto o container está ligado.

⚠️  Privacidade: para saber onde clicar, o Claude tira prints da sua tela. Cada
print vai para a Anthropic junto com a conversa, como qualquer resultado de
ferramenta, com tudo o que estiver visível: mensagens, e-mails, senhas na tela,
dados de outras pessoas. Antes de pedir algo no desktop, feche ou minimize o
que não deve ser visto. Os prints também ficam salvos neste PC (o próximo
passo oferece apagá-los sozinho).

Se não quiser, dá para instalar sem as ferramentas de desktop."""

WITHOUT_DESKTOP = """Sem as ferramentas de desktop, o Claude não tira prints nem mexe no seu
computador por você: nada da sua tela vai para a Anthropic. A única perda: ao
pedir algo pelo app do Claude, ele não consegue clicar nem digitar no
desktop. Você continua vendo e controlando a tela pelo app remote-coding, com
as suas mãos; e o Claude continua com o terminal e os arquivos, como em
qualquer sessão do Claude Code."""

LATER_DESKTOP = """Para ligar as ferramentas de desktop depois, já sabendo do aviso:
  make mcp-register"""


def desktop_choice(system: System) -> str:
    """The privacy notice, before Claude Code gets the desktop tools: "with"
    (accepted), "without" (the install goes on with the tools off), or "stop".
    Already registered means accepted on an earlier run."""
    if mcp_registered(system):
        return "with"
    system.say(f"\n{PRIVACY}")
    if system.ask("\nEntendi que os prints da tela vão para a Anthropic. Ligar as ferramentas de desktop?"):
        return "with"
    system.say(f"\n{WITHOUT_DESKTOP}")
    if system.ask("\nContinuar a instalação sem as ferramentas de desktop?"):
        return "without"
    return "stop"


MCP_STEP = Step(
    "Ferramentas de desktop no Claude Code",
    done=mcp_registered,
    auto=lambda system: make(system, "mcp-register"),
    # The notice and the consent come before, in `desktop_choice`.
    manual="""  Num terminal:
    claude mcp add --scope user desktop -- docker exec -i remote-coding remote-coding mcp
  Confira com: claude mcp get desktop""",
)


CLEANUP_TIMER = "claude-screenshot-cleanup.timer"


def cleanup_on(system: System) -> bool:
    return system.run("systemctl", "--user", "is-enabled", CLEANUP_TIMER)[0] == 0


CLEANUP_STEP = Step(
    "Limpeza dos prints",
    done=cleanup_on,
    auto=lambda system: make(system, "cleanup-install"),
    intro="O Claude Code guarda cada print da tela no disco, junto da conversa, em\n"
    "~/.claude/projects/<pasta>/<sessão>/tool-results/ (uns 350 KB cada; usar o\n"
    "desktop pode tirar centenas por dia). Ninguém apaga esses arquivos sozinho.\n"
    "Este passo instala uma limpeza que roda de hora em hora e apaga só esses prints\n"
    "com mais de 24 horas; as conversas e o resto ficam.",
    consent="Instalar a limpeza automática dos prints?",
    on_decline="skip",
    later="Para instalar depois: make cleanup-install.",
    manual=f"""  Na pasta {ROOT}:
    make cleanup-install
  Confira com: systemctl --user list-timers {CLEANUP_TIMER}""",
)


def whisper_ready(system: System) -> bool:
    return (
        system.exists(WHISPER_PYTHON)
        and system.run(str(WHISPER_PYTHON), "-c", "import faster_whisper")[0] == 0
    )


WHISPER_STEP = Step(
    "Whisper (voz no PC)",
    done=whisper_ready,
    auto=lambda system: make(system, "whisper-install"),
    intro="O 🎤 do chat entende a fala de dois jeitos: pelo reconhecimento do Chrome\n"
    "(Google, nada a instalar; o áudio passa pelo Google) ou pelo Whisper, aqui no\n"
    "PC (o áudio não sai daqui, e ele entende bem melhor termos em inglês no meio\n"
    "do português). O Whisper usa a placa NVIDIA se houver; senão, o processador\n"
    "(mais lento). Baixa ~1,5 GB (mais com placa NVIDIA), em\n"
    "~/.local/share/remote-coding-whisper. Sem ele, o app usa o Google.",
    consent="Instalar o Whisper?",
    on_decline="skip",
    later="Para instalar depois: make whisper-install.",
    manual=f"""  Precisa do python3-venv (sudo apt install python3-venv). Na pasta {ROOT}:
    make whisper-install""",
)


def totp_ready(system: System) -> bool:
    return system.exists(DATA_DIR / "totp.json")


def setup_totp(system: System) -> bool:
    if not make(system, "totp-setup"):
        return False
    while True:
        code = system.text("Código de 6 dígitos que o app mostra (vazio para desistir)")
        if not code:
            return False
        if make(system, "totp-confirm", f"CODE={code}"):
            return True
        system.say("  Código não aceito. Confira se é o do remote-coding e tente de novo.")


TOTP_STEP = Step(
    "App autenticador",
    done=totp_ready,
    auto=setup_totp,
    intro="Para entrar no app do celular você vai usar um código de 6 dígitos que muda a "
    "cada 30 segundos, de um app autenticador. Se ainda não tem um, instale: Aegis ou "
    "2FAS (Android), Google Authenticator (Android e iPhone).\n"
    "Em seguida aparece um QR code: no app autenticador, toque em + e leia o QR.",
    consent="Pronto para ver o QR code?",
    manual=f"""  Se o QR não leu (terminal pequeno, fonte grande): logo abaixo dele aparece
  a chave em texto. No app autenticador: + > "Inserir chave de configuração"
  (ou "Digitar manualmente"), tipo "Baseado em tempo", e copie a chave.
  Depois, na pasta {ROOT}:
    make totp-confirm CODE=<código de 6 dígitos do app>
  Se precisar de outro QR: make totp-replace""",
)


def adb_of(system: System) -> phone.Run:
    return lambda *args: system.run("adb", *args)


def phone_connected(system: System) -> bool:
    return bool(phone.attempt(adb_of(system), phone.SOCKET))


def wait_for(system: System, seconds: float, found: Callable[[], object]) -> object:
    """Polls every 2 s; whatever `found` returns once it is truthy, or None."""
    for _ in range(int(seconds / 2)):
        result = found()
        if result:
            return result
        system.sleep(2)
    return None


def pairing_addresses(system: System) -> list[str]:
    code, out = system.run("adb", "mdns", "services")
    if code != 0:
        return []
    return [
        parts[2]
        for parts in (line.split() for line in out.splitlines())
        if len(parts) >= 3 and parts[1].rstrip(".") == "_adb-tls-pairing._tcp"
    ]


DEVELOPER_OPTIONS = """No celular (Android), uma vez só:
  1. Configurações > Sobre o telefone > toque 7 vezes em "Número da versão"
     (Samsung: Sobre o telefone > Informações do software; Xiaomi: "Versão
     da MIUI/HyperOS"). Ele avisa que você agora é desenvolvedor.
  2. Abra as Opções do desenvolvedor (Configurações > Sistema, ou direto em
     Configurações, conforme a marca)."""

WIRELESS = """  3. Ligue "Depuração sem fio" (o celular no mesmo Wi-Fi do PC) e permita
     na rede atual.
  4. Toque no nome "Depuração sem fio" e depois em "Parear o dispositivo com
     um código de pareamento". Deixe essa tela aberta."""

USB = """  3. Ligue "Depuração USB" e conecte o cabo (um cabo de dados, não só de
     carga).
  4. No celular, aceite "Permitir depuração USB" e marque "sempre permitir
     deste computador"."""


def pair_wireless(system: System) -> bool:
    system.say(WIRELESS)
    system.say("\nProcurando a tela de pareamento do celular na rede…")
    found = wait_for(system, 60, lambda: pairing_addresses(system))
    if not found:
        # Many routers hide devices from each other's announcements.
        system.say("  Não achei pela rede (alguns roteadores escondem os aparelhos uns dos outros).")
        address = system.text(
            "Digite o IP e a porta que aparecem na tela de pareamento (ex.: 192.168.0.20:37123)"
        )
        if not address:
            return False
    else:
        address = found[0]
        system.say(f"  Achei o celular em {address}.")
    code = system.text("Código de pareamento de 6 dígitos que o celular mostra")
    if not code or system.interactive("adb", "pair", address, code) != 0:
        return False
    system.say("\nPareado. Conectando…")
    if wait_for(system, 30, lambda: phone_connected(system)):
        return True
    # Paired, but its connection is not announced: the port on the wireless
    # debugging screen itself (not the pairing one) connects directly.
    address = system.text(
        "Não achei a conexão pela rede. Digite o IP e a porta da tela \"Depuração sem fio\" "
        "(em \"Endereço IP e porta\")"
    )
    return bool(address) and system.run("adb", "connect", address)[0] == 0 and phone_connected(system)


def pair_usb(system: System) -> bool:
    system.say(USB)
    system.say("\nEsperando o celular aparecer pelo cabo…")
    return bool(wait_for(system, 90, lambda: phone_connected(system)))


def connect_phone(system: System) -> bool:
    system.say(DEVELOPER_OPTIONS)
    if system.ask("\nConectar pelo Wi-Fi (sem cabo)?"):
        return pair_wireless(system)
    return pair_usb(system)


PHONE_STEP = Step(
    "Celular conectado pelo adb",
    done=phone_connected,
    auto=connect_phone,
    intro="Agora o celular. O caminho local usa a depuração do Android (adb): pelo Wi-Fi "
    "de casa, ou por cabo USB.",
    manual="""  Pelo Wi-Fi, num terminal:
    adb pair <IP:porta da tela de pareamento> <código de 6 dígitos>
    adb connect <IP:porta da tela "Depuração sem fio">
  (a porta de parear e a de conectar são diferentes; as duas aparecem no
  celular, em Opções do desenvolvedor > Depuração sem fio.)
  Se não conecta pelo Wi-Fi: alguns roteadores (de operadora, ou com "isolamento
  de clientes"/"AP isolation", ou numa rede de visitantes) não deixam um
  aparelho falar com o outro. Use outro Wi-Fi, desligue esse isolamento no
  roteador, ou vá pelo cabo USB com a Depuração USB ligada.
  Pelo cabo: o celular deve aparecer como "device" em
    adb devices
  ("unauthorized": aceite o aviso na tela do celular).""",
)


def paired_devices(system: System) -> str:
    code, out = system.run("docker", "exec", CONTAINER, "remote-coding", "devices")
    return out if code == 0 else ""


def has_paired_device(system: System) -> bool:
    out = paired_devices(system)
    return bool(out) and "No paired devices" not in out


APP_STEP = Step(
    "App da tela no celular",
    done=has_paired_device,
    auto=lambda system: make(
        system, "pair", "LOCAL=1", f"NAME={system.text('Nome do celular, para a lista de aparelhos', 'celular')}"
    )
    and system.ask("Entrou no app com o código do autenticador?"),
    intro="Por último, o app da tela. Vai aparecer um QR code válido por 2 minutos:\n"
    "  1. Leia com a câmera do celular e abra o link no Chrome.\n"
    "  2. Digite o código do app autenticador.\n"
    "  3. No Chrome, menu ⋮ > \"Instalar app\" (ou \"Adicionar à tela inicial\").\n"
    "     O ícone do remote-coding aparece junto dos outros apps.",
    consent="Mostrar o QR code agora?",
    manual=f"""  Se a câmera não leu o QR: abaixo dele aparece o link (http://localhost:8084/#…).
  Digite esse link no Chrome do celular, inteiro, antes de 2 minutos.
  Se a página não abre, o celular saiu do adb: na pasta {ROOT},
    make phone
  e gere outro QR com
    make pair LOCAL=1 NAME=celular
  Use o Chrome: outros navegadores podem não instalar o app.""",
)


IPHONE = """O caminho local usa a depuração do Android (adb), que o iPhone não tem.
No iPhone, a tela do PC só chega pelo domínio (Cloudflare Access e um túnel),
que precisa de um domínio seu: veja docs/cloudflare-access.md. O resto (as
ferramentas de desktop do Claude, o app autenticador) segue igual."""


ONLINE = """
Para usar:
  make online    liga tudo: a tela, as ferramentas do Claude, o chat do app
                 e o vigia que reconecta o celular sozinho se o Wi-Fi cair.
  make offline   desliga tudo: nada deste PC responde ao celular.
Nada liga sozinho quando o PC inicia.

No celular, o app remote-coding mostra a tela e tem o chat com o Claude (💬).
Para conversar também pelo app do Claude (Remote Control), opcional:
  make remote-control-on WORKDIR=~/Projetos"""

DOMAIN = """
Fora de casa: o caminho local só funciona com o celular no mesmo Wi-Fi do PC
(ou no cabo). Para usar de qualquer lugar é preciso um domínio seu no
Cloudflare (Access e um túnel). O passo a passo está em docs/cloudflare-access.md."""


def system_ready(system: System, android: bool) -> bool:
    """The checks, until nothing blocks or the person stops."""
    while True:
        found = checks(system, android)
        report(system, found)
        offer_installs(system, found)
        blocking = [check.name for check in found if not check.ok and check.blocks]
        if not blocking:
            return True
        system.say(f"\nFalta resolver: {', '.join(blocking)} (veja acima como).")
        if system.choose("E agora?", ["Resolvi, pode conferir de novo", STOP]) != 0:
            return False
        system.say("")


def main(system: System) -> int:
    system.say("remote-coding: instalação guiada\n")
    # First: it decides whether adb is needed at all.
    android = system.choose("Qual é o seu celular?", ["Android", "iPhone"]) == 0
    if not android:
        system.say(f"\n{IPHONE}")
    system.say("\n1. Conferindo o sistema (nada é alterado nesta etapa):\n")
    if not system_ready(system, android):
        return 1

    system.say("\n2. Configurando (cada passo pergunta antes):")
    stopped = "\nParei aqui. Rode make install de novo para continuar: o que já foi feito é pulado."
    for step in (CONTAINER_STEP, SERVICES_STEP):
        if not run_step(system, step):
            system.say(stopped)
            return 1
    desktop = desktop_choice(system)
    if desktop == "stop":
        system.say(stopped)
        return 1
    # Without the tools no screenshot is ever taken: nothing to clean up.
    steps = [MCP_STEP, CLEANUP_STEP] if desktop == "with" else []
    steps += [WHISPER_STEP, TOTP_STEP]
    if android:
        steps += [PHONE_STEP, APP_STEP]
    for step in steps:
        if not run_step(system, step):
            system.say(stopped)
            return 1

    system.say(ONLINE)
    if desktop == "without":
        system.say(f"\nAs ferramentas de desktop ficaram desligadas. {LATER_DESKTOP}")
    if system.ask("\nLigar agora (make online)?"):
        make(system, "online")
    if android:
        system.say(DOMAIN)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(System()))
    except (KeyboardInterrupt, EOFError):
        print("\nInterrompido. Rode make install de novo quando quiser: o que já foi feito é pulado.")
        sys.exit(130)
