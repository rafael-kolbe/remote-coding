#!/usr/bin/env python3
"""Updates this clone to the latest release (`make update`), and tells the
person when there is one (`make online`).

- `update.py` (`make update`): brings the checkout to the newest `vX.Y.Z`
  tag, then runs the new version's own `update.py restart`, which puts back
  what was on: the units `make online` starts (reinstalled, since they may
  have changed), the screenshot cleanup, the container (with the new
  version's image), the phone's watcher and the chat service (started
  when the rest is on, also the first time, coming from a version without
  it). Remote Control stays as it was, switched on or not, and is left
  running: the session that asked for the update may be one of its own.
- `update.py check [--notify]` (`make online`): asks GitHub for the newest
  tag and says so when it is newer than this clone; nothing changes.

Releases, not the tip of `main`: the ready-made image exists per release
(.github/workflows/image.yml), and a release is what was tested as a whole.
Nothing updates without the person asking: the check only tells.

It stops, changing nothing, when the clone is not one it can move forward
safely: another branch checked out, files edited by hand, or commits the
release does not have. Then it says what it found and how to go on.
"""

from __future__ import annotations

import argparse
import importlib.util
import re
import sys
from pathlib import Path


def load_setup():
    """scripts/setup.py, for its `System` (the machine, faked in tests) and
    the names of what it installs."""
    spec = importlib.util.spec_from_file_location(
        "setup_wizard", Path(__file__).with_name("setup.py")
    )
    module = importlib.util.module_from_spec(spec)
    # Registered first: dataclasses look their module up while the class is made.
    sys.modules["setup_wizard"] = module
    spec.loader.exec_module(module)
    return module


setup = load_setup()
System = setup.System

ROOT = setup.ROOT
CRATE = ROOT / "crates/remote-coding/Cargo.toml"
BRANCH = "main"
PHONE_WATCH = "remote-coding-phone.service"
CHAT = "remote-coding-chat.service"
REMOTE_CONTROL = "claude-remote-control.service"

UPDATE_TITLE = "Versão nova do remote-coding"


def parse_version(text: str) -> tuple[int, int, int] | None:
    """`(1, 2, 0)` from "v1.2.0" or "1.2.0"; `None` for anything else."""
    match = re.fullmatch(r"v?(\d+)\.(\d+)\.(\d+)", text.strip())
    return None if match is None else tuple(int(part) for part in match.groups())


def shown(version: tuple[int, int, int]) -> str:
    return ".".join(map(str, version))


def current_version(system: System) -> tuple[int, int, int] | None:
    """The version of the checked-out code (the crate's, like the Makefile)."""
    match = re.search(r'^version = "(.+)"$', system.read(CRATE), re.M)
    return None if match is None else parse_version(match.group(1))


def newest(tags: list[str]) -> str | None:
    """The tag of the highest release among `tags`."""
    releases = [(parse_version(tag), tag) for tag in tags]
    found = [(version, tag) for version, tag in releases if version is not None]
    return max(found)[1] if found else None


# ---------------------------------------------------------------------------
# check: is there a newer release? Read only.


def remote_tags(system: System) -> list[str] | None:
    """The release tags on GitHub; `None` when it cannot be reached."""
    code, out = system.run("git", "ls-remote", "--tags", "--refs", "origin", "v*")
    if code != 0:
        return None
    return [line.split("refs/tags/", 1)[1] for line in out.splitlines() if "refs/tags/" in line]


def newer_release(system: System) -> str | None:
    """The newest release when it is newer than this clone."""
    tags = remote_tags(system)
    here = current_version(system)
    latest = newest(tags or [])
    if latest is None or here is None:
        return None
    return latest if parse_version(latest) > here else None


def check(system: System, notify: bool) -> int:
    """Says when there is a newer release. Never fails: no network, no news."""
    latest = newer_release(system)
    if latest is None:
        return 0
    here = current_version(system)
    body = (
        f"A versão {latest.lstrip('v')} saiu (aqui está a {shown(here)}). "
        f"Para atualizar, na pasta {ROOT}: make update"
    )
    system.say(f"{UPDATE_TITLE}: {body}")
    if notify and system.which("notify-send"):
        system.run("notify-send", "--app-name=remote-coding", UPDATE_TITLE, body)
    return 0


# ---------------------------------------------------------------------------
# update: move the clone to the newest release.

OTHER_BRANCH = """O make update só atualiza a branch {branch}, e esta pasta está na {current}.
Para voltar: git switch {branch}   (depois, make update de novo)"""

EDITED = """Estes arquivos do projeto foram mudados à mão, e a atualização poderia
misturar ou perder essas mudanças:
{files}
Para guardar as mudanças e atualizar: git stash, make update, git stash pop.
Para descartá-las: git checkout -- <arquivo>. Depois, make update de novo."""

DIVERGED = """A branch {branch} daqui tem commits que a versão {tag} não tem, então
não dá para só avançar para ela. Para ver quais são:
    git log --oneline {tag}..{branch}
Se não precisar deles: git reset --hard {tag} (apaga esses commits!)."""

NO_NETWORK = """Não consegui falar com o GitHub (sem internet?). Nada mudou.
O que o git disse:
{output}"""


def update(system: System) -> int:
    """Moves the clone to the newest release, then restarts with its code."""
    code, branch = system.run("git", "rev-parse", "--abbrev-ref", "HEAD")
    branch = branch.strip()
    if code != 0:
        system.say(f"Esta pasta não é um clone do git ({ROOT}): baixe de novo com git clone.")
        return 1
    if branch != BRANCH:
        system.say(OTHER_BRANCH.format(branch=BRANCH, current=branch))
        return 1
    _, edited = system.run("git", "status", "--porcelain", "--untracked-files=no")
    if edited.strip():
        files = "\n".join(f"    {line[3:]}" for line in edited.splitlines() if line.strip())
        system.say(EDITED.format(files=files))
        return 1

    system.say("Procurando a última versão…")
    # --force: a release tag moved on GitHub (a fixed release) moves here too.
    code, out = system.run("git", "fetch", "--tags", "--force", "origin")
    if code != 0:
        system.say(NO_NETWORK.format(output=out.strip()))
        return 1
    _, tags = system.run("git", "tag", "--list", "v*")
    latest = newest(tags.split())
    if latest is None:
        system.say("Nenhuma versão publicada encontrada. Nada mudou.")
        return 1
    before = current_version(system)
    if system.run("git", "merge-base", "--is-ancestor", latest, "HEAD")[0] == 0:
        system.say(f"Já está na última versão ({shown(before)}).")
        return 0
    if system.run("git", "merge", "--ff-only", latest)[0] != 0:
        system.say(DIVERGED.format(branch=BRANCH, tag=latest))
        return 1
    system.say(f"Código atualizado: {shown(before)} → {latest.lstrip('v')}.")
    # The new version's own code puts things back on: what to restart, and
    # how, may have changed with it.
    return system.interactive(sys.executable, str(ROOT / "scripts/update.py"), "restart")


# ---------------------------------------------------------------------------
# restart: put back on what was on, with the new code (run after the update).

AFTER_CONTAINER = """O container voltou com a versão nova. As conversas do Claude que já estavam
abertas perdem as ferramentas de desktop: numa delas, /mcp reconecta (ou abra
uma conversa nova). O app do celular recarrega sozinho."""

REMOTE_CONTROL_KEPT = """O app agora tem o chat com o Claude (💬), sem o app do Claude. O Remote
Control continua ligado como antes; se não for mais usá-lo:
make remote-control-off."""

REMOTE_CONTROL_CHANGED = """A unidade do Remote Control mudou nesta versão. Ela fica ligada como está
(pode ser a conversa que pediu a atualização); para usar a nova, quando
puder: make offline e depois make online."""

STAYED_OFF = "O container estava desligado e continua assim: make online quando quiser."


def unit_active(system: System, unit: str) -> bool:
    return system.run("systemctl", "--user", "is-active", unit)[0] == 0


def restart(system: System) -> int:
    """Reinstalls what was installed and restarts what was running."""
    failed = False
    online = setup.container_running(system)
    # Read before anything is reinstalled: whether this comes from a version
    # without the chat.
    chat_is_new = not system.exists(setup.CHAT_UNIT)
    if setup.services_installed(system):
        failed |= system.interactive("make", "service-install") != 0
    unit = setup.REMOTE_CONTROL_UNIT
    workdir = setup.installed_workdir(system)
    if workdir is not None:
        before = system.read(unit)
        failed |= system.interactive("make", "remote-control-install", f"WORKDIR={workdir}") != 0
        if chat_is_new:
            system.say(REMOTE_CONTROL_KEPT)
        elif (
            system.exists(unit)
            and system.read(unit) != before
            and unit_active(system, REMOTE_CONTROL)
        ):
            system.say(REMOTE_CONTROL_CHANGED)
    if setup.cleanup_on(system):
        failed |= system.interactive("make", "cleanup-install") != 0
    if online:
        if system.interactive("make", "up") == 0:
            system.say(AFTER_CONTAINER)
        else:
            failed = True
    else:
        system.say(STAYED_OFF)
    # Restarted, so they run the new version's scripts; the chat also when
    # it was not running yet but the rest is on (new in this version).
    for unit, wanted in ((PHONE_WATCH, False), (CHAT, online and system.exists(setup.CHAT_UNIT))):
        if wanted or unit_active(system, unit):
            failed |= system.run("systemctl", "--user", "restart", unit)[0] != 0
    if failed:
        system.say("Algo acima falhou: a mensagem diz o quê. Rodar make update de novo é seguro.")
        return 1
    system.say("Atualização concluída.")
    return 0


def main(argv: list[str], system: System | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("command", nargs="?", default="update", choices=["update", "check", "restart"])
    parser.add_argument("--notify", action="store_true", help="check: also a desktop notification")
    args = parser.parse_args(argv)
    system = system or System()
    if args.command == "check":
        return check(system, args.notify)
    if args.command == "restart":
        return restart(system)
    if system.which("git") is None:
        system.say("O git não está instalado.")
        return 1
    return update(system)


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except KeyboardInterrupt:
        sys.exit(130)
