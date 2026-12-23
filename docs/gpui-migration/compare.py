"""Capture comparable GTK and GPUI screenshots on Linux with synthetic data.

Run from the checkout after cargo build. Requires an installed GTK Tsukimi
and its schema, Xvfb, xdotool, ImageMagick and dbus-run-session.
Set TSUKIMI_TEST_INPUT=1 to run keyboard, modal and pagination checks with
xclip inside the isolated display.
"""
import argparse
from functools import lru_cache
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit


@lru_cache(maxsize=16)
def cover(index, landscape):
    """Distinct colors and numbers make ordering and cropping visible."""
    colors = ["#764344", "#2b515a", "#464083", "#674525", "#6e3b6c", "#325937"]
    size = "480x270" if landscape else "320x480"
    return subprocess.check_output([
        "magick", "-size", size, f"gradient:{colors[index % len(colors)]}-#101425",
        "-font", "DejaVu-Sans", "-pointsize", "72", "-fill", "#eeeeee",
        "-gravity", "center", "-annotate", "0", f"{index:02d}", "png:-",
    ])


class Library(BaseHTTPRequestHandler):
    def log_request(self, code="-", size="-"):
        self.log_message("%s %s", urlsplit(self.path).path, code)

    def do_GET(self):
        url = urlsplit(self.path)
        path = url.path
        query = parse_qs(url.query)
        category = query.get("IncludeItemTypes", ["Movie"])[0].split(",")[0]
        if category == "People":
            category = "Person"
        if "/Images/" in path:
            owner, kind = path.split("/Images/", 1)
            number = "0" if owner.endswith("/c1") else owner.rsplit("-", 1)[-1]
            if not number.isdigit() or int(number) == 6:
                self.send_error(404)
                return
            image = cover(int(number), kind.startswith(("Thumb", "Backdrop")))
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.send_header("Content-Length", str(len(image)))
            self.end_headers()
            self.wfile.write(image)
            return
        items = [
            dict(Name=f"Local Movie {i}", Id=f"{category}-{i}", Type=category, ProductionYear=2025,
                 ImageTags={"Primary": f"cover{i}", "Thumb": f"thumb{i}"},
                 BackdropImageTags=[f"backdrop{i}"], Overview=f"Example {i}",
                 UserData={"Played": False, "IsFavorite": True})
            for i in range(1, 7)
        ]
        if path.endswith("/NextUp"):
            print("Next Up limit", query.get("Limit"), flush=True)
        if path.endswith("/Views"):
            items = [dict(Name="Cinema", Id="c1", ImageTags={"Primary": "library"}, Type="CollectionFolder", CollectionType="movies")]
        result = dict(Items=items, TotalRecordCount=len(items), StartIndex=0)
        if "SearchTerm" in query:
            start = int(query["StartIndex"][0])
            limit = int(query["Limit"][0])
            print("Search request", start, query.get("filters", []), flush=True)
            rows = [dict(items[0], Id=f"search-{i}", Name=f"Search result {i}")
                    for i in range(start, min(65, start + limit))]
            result = dict(Items=rows, TotalRecordCount=65, StartIndex=start)
        elif path.endswith("/Latest"):
            result = items
        elif path.endswith("/Users/u1"):
            result = dict(Name="Viewer", Id="u1", Policy={"IsAdministrator": False})
        elif path.split("/")[-1].rsplit("-", 1)[-1].isdigit() and "/Items/" in path:
            result = items[0]
        data = json.dumps(result).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def configure(port):
    # Feed both builds the GTK account format to exercise first-run migration.
    account = dict(user_id="u1", username="Viewer", access_token="fixture", server_type="Jellyfin",
                   servername="Demo", server="http://127.0.0.1", port=str(port), password="")
    for key, value in [
        ("accounts", json.dumps([account])),
        ("is-auto-select-server", "true"),
        ("preferred-server", "Demo"),
    ]:
        subprocess.run(["gsettings", "set", "moe.tsuna.tsukimi", key, value], check=True)


class FixtureServer(ThreadingHTTPServer):
    # The favourites page requests every shelf's covers concurrently.
    request_queue_size = 128


def capture(binary, prefix, signed_in):
    with FixtureServer(("127.0.0.1", 0), Library) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        if signed_in:
            configure(server.server_port)
        app = subprocess.Popen([binary])
        try:
            window = subprocess.check_output(
                ["xdotool", "search", "--sync", "--onlyvisible", "--pid", str(app.pid)],
                text=True, timeout=25,
            ).splitlines()[-1]
            subprocess.run(["xdotool", "windowsize", window, "1100", "760"], check=True)
            subprocess.run(["xdotool", "windowfocus", window], check=True)
            time.sleep(2)
            pages = ([("home", None), ("liked", (75, 152)), ("search", (75, 196)), ("settings", (175, 730))]
                     if signed_in else [("welcome", None), ("add", (550, 519))])
            for page, point in pages:
                if point:
                    subprocess.run(["xdotool", "mousemove", "--window", window,
                                    *map(str, point), "click", "1"], check=True)
                    time.sleep(2 if page == "liked" else 1)
                target = window
                if page == "settings" and prefix.name == "gtk":
                    # AdwPreferencesWindow is a separate modal X11 window.
                    windows = subprocess.check_output(
                        ["xdotool", "search", "--onlyvisible", "--pid", str(app.pid)], text=True
                    ).splitlines()
                    target = next(w for w in windows if w != window and subprocess.check_output(
                        ["xdotool", "getwindowname", w], text=True).strip() == "Settings")
                subprocess.run(["import", "-window", target, f"{prefix}-{page}.png"], check=True)
            if signed_in and prefix.name == "gpui":
                for previous, page in [("home", "liked"), ("liked", "search"), ("search", "settings")]:
                    if subprocess.run([
                        "magick", "compare", "-metric", "AE", f"{prefix}-{previous}.png",
                        f"{prefix}-{page}.png", "null:"
                    ], capture_output=True).returncode != 1:
                        raise RuntimeError(f"Sidebar click did not open {page}")
            if prefix.name == "gpui" and os.getenv("TSUKIMI_TEST_INPUT"):
                interactions(window, prefix, signed_in)
        finally:
            app.terminate()
            try:
                app.wait(timeout=5)
            except subprocess.TimeoutExpired:
                app.kill()
                app.wait()
            server.shutdown()


def interactions(window, prefix, signed_in):
    def run(*args):
        subprocess.run(["xdotool", *map(str, args)], check=True)
        time.sleep(0.35)

    def click(x, y):
        run("mousemove", "--window", window, x, y, "click", 1)

    def shot(name):
        time.sleep(0.35)
        subprocess.run(["import", "-window", window, f"{prefix}-{name}.png"], check=True)

    def assert_text(expected):
        run("key", "ctrl+a", "key", "ctrl+c")
        actual = subprocess.check_output(
            ["xclip", "-selection", "clipboard", "-out"], text=True, timeout=3)
        if actual != expected:
            raise RuntimeError(f"Expected {expected!r} in the focused input, got {actual!r}")
        run("key", "Right")

    if not signed_in:
        run("type", "Demo")
        assert_text("Demo")
        run("key", "Tab")
        run("type", "localhost")
        shot("form-entry")
        assert_text("localhost")
        run("key", "Escape")
        shot("form-closed")
        return

    click(255, 119)
    click(540, 122)
    run("type", "Subtitle")
    shot("preference-search")
    assert_text("Subtitle")
    run("key", "Escape")
    shot("preference-search-closed")
    run("key", "Escape")
    shot("preference-closed")
    click(400, 73)
    run("type", "example")
    shot("query")
    run("mousemove", "--window", window, 500, 600, "click", "--repeat", 62, "--delay", 20, 5)
    shot("scroll")
    click(1036, 72)
    shot("filters")
    click(430, 167)
    shot("filtered")
    click(63, 106)
    time.sleep(1)
    click(1067, 624)
    shot("more")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--gtk", default="/usr/bin/tsukimi")
    parser.add_argument("--gpui", default="target/debug/tsukimi")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    for label, binary in [("gtk", args.gtk), ("gpui", args.gpui)]:
        for state in ("empty", "library"):
            with tempfile.TemporaryDirectory() as home:
                env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=home + "/config",
                           XDG_CACHE_HOME=home + "/cache", XDG_DATA_HOME=home + "/data",
                           TSUKIMI_COMPARE="1", GSETTINGS_BACKEND="keyfile", GDK_BACKEND="x11", GTK_A11Y="none",
                           GSK_RENDERER="cairo", LC_ALL="C.UTF-8")
                env.pop("WAYLAND_DISPLAY", None)
                with (args.output / f"{label}-{state}.log").open("w") as log:
                    subprocess.run(["xvfb-run", "-a", "-s", "-screen 0 1440x1000x24",
                                    "dbus-run-session", "--", sys.executable, __file__,
                                    "--capture", binary, str(args.output / label), state],
                                   env=env, stdout=log, stderr=log, check=True, timeout=50)
    log_text = (args.output / "gpui-library.log").read_text()
    if "/Users/u1/Views" not in log_text:
        raise RuntimeError("The GTK fixture account did not load the library")
    if "ApiKey=fixture" in log_text:
        raise RuntimeError("An image error logged the fixture token")
    if os.getenv("TSUKIMI_TEST_INPUT"):
        for expected in ("Search request 0 []", "Search request 50 []",
                         "Search request 0 ['IsPlayed']", "Next Up limit ['100']"):
            if expected not in log_text:
                raise RuntimeError(f"Missing interaction in GPUI log: {expected}")
    for page in ("welcome", "add", "home", "liked", "search", "settings"):
        subprocess.run(["magick", args.output / f"gtk-{page}.png",
                        args.output / f"gpui-{page}.png", "+append",
                        args.output / f"compare-{page}.png"], check=True)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--capture"]:
        if os.getenv("GSETTINGS_BACKEND") != "keyfile" or not os.getenv("TSUKIMI_COMPARE"):
            raise SystemExit("Run compare.py with an output directory")
        capture(sys.argv[2], Path(sys.argv[3]), sys.argv[4] == "library")
    else:
        main()
