"""Fetch public web pages for Graphite's text browser through its private VM serial pipe."""
import argparse
from html.parser import HTMLParser
from html import escape
import http.client
import ipaddress
import socket
import subprocess
import tempfile
from pathlib import Path
from email.parser import BytesParser
import time
from urllib.parse import urljoin, urlsplit, urldefrag

LIMIT = 512 * 1024
PAGE_BYTES = 7800


class Reader(HTMLParser):
    def __init__(self, url):
        super().__init__(convert_charrefs=True)
        self.url = url
        self.blocks = []
        self.links = []
        self.hidden = 0
        self.title = []
        self.in_title = False

    def handle_starttag(self, tag, attrs):
        if tag == "title":
            self.in_title = True
        if tag in ("style", "script", "head", "template"):
            self.hidden += 1
        if self.hidden:
            return
        if tag in ("p", "li", "br", "div", "h1", "h2", "h3", "tr"):
            self.blocks.append("\n")
        if tag == "a":
            href = dict(attrs).get("href")
            if href and len(self.links) < 40:
                target = urldefrag(urljoin(self.url, href)).url
                if urlsplit(target).scheme in ("http", "https"):
                    if target not in self.links:
                        self.links.append(target)
                    self.blocks.append(f'<a href="{escape(target, quote=True)}">[{self.links.index(target)+1}] ')

    def handle_endtag(self, tag):
        if tag == "title":
            self.in_title=False
        if tag == "a" and not self.hidden:
            self.blocks.append("</a>")
        if tag in ("style", "script", "head", "template"):
            self.hidden = max(0, self.hidden - 1)
        elif not self.hidden and tag in ("p", "li", "div", "h1", "h2", "h3"):
            self.blocks.append("\n")

    def handle_data(self, data):
        if self.in_title:
            self.title.append(data)
        if not self.hidden:
            self.blocks.append(escape(data.replace("\n", " "), quote=False))


def fetch(url):
    for _ in range(6):
        parsed = urlsplit(url)
        if parsed.scheme not in ("https", "http") or not parsed.hostname or parsed.username or parsed.password:
            raise ValueError("Use a public HTTP or HTTPS address.")
        port = parsed.port or (443 if parsed.scheme == "https" else 80)
        if port not in (80, 443):
            raise ValueError("Use the standard web port.")
        addresses = socket.getaddrinfo(parsed.hostname, port, type=socket.SOCK_STREAM)
        public = [a for a in addresses if ipaddress.ip_address(a[4][0]).is_global]
        if not public:
            raise ValueError("Only public web addresses are supported.")
        with tempfile.TemporaryDirectory() as temp:
            headers = Path(temp) / "headers"
            body = Path(temp) / "body"
            addr = public[0][4][0]
            if ":" in addr:
                addr = "[" + addr + "]"
            # Windows curl uses the PC's certificate store. Inspect every redirect.
            result = subprocess.run([
                "curl.exe", "-q", "--silent", "--show-error", "--globoff",
                "--proto", "=http,https", "--max-time", "12", "--max-filesize", str(LIMIT),
                "--resolve", f"{parsed.hostname}:{port}:{addr}",
                "--dump-header", str(headers), "--output", str(body),
                "--write-out", "%{http_code}", "--url", url,
            ], capture_output=True, timeout=14)
            if result.returncode:
                raise OSError("The host could not retrieve this page.")
            status = int(result.stdout)
            last_header = headers.read_bytes().strip().split(b"\r\n\r\n")[-1]
            fields = BytesParser().parsebytes(last_header.partition(b"\n")[2])
            if status in (301, 302, 303, 307, 308) and fields.get("Location"):
                url = urljoin(url, fields["Location"])
                continue
            if status != 200:
                raise ValueError(f"Server returned HTTP {status}.")
            if fields.get_content_type() not in ("text/html","text/plain","application/xhtml+xml"):
                raise ValueError("This browser opens HTML and plain text.")
            raw = body.read_bytes()[:LIMIT]
            reader = Reader(url)
            decoded = raw.decode(fields.get_content_charset() or "utf-8", errors="replace")
            if fields.get_content_type() == "text/plain":
                reader.blocks.append(escape(decoded, quote=False))
            else:
                reader.feed(decoded)
            paragraphs = [" ".join(line.split()) for line in "".join(reader.blocks).splitlines() if line.strip()]
            heading = escape(" ".join("".join(reader.title).split()) or parsed.hostname, quote=False)
            content = "<h1>" + heading + "</h1>" + "</p>".join(paragraphs)
            page = b"\x1e" + url.encode("ascii", "replace") + b"\n" + content.encode("ascii", "replace")
            if len(page) > PAGE_BYTES:
                page = page[:PAGE_BYTES] + b"</p>[Page shortened]"
            return url, page, reader.links
    raise ValueError("Too many redirects.")


def serve(pipe):
    links, history = [], []
    page = b""
    offset = 0
    while True:
        request = bytearray()
        while len(request) < 256:
            byte = pipe.read(1)
            if not byte:
                return
            request.extend(byte)
            if byte == b"\n":
                break
        request = bytes(request)
        if not request:
            return
        if request.startswith(b"G"):
            try:
                address = request[1:].decode("ascii").strip()
                if address == "@back":
                    if len(history) < 2:
                        raise ValueError("No earlier web page.")
                    address = history[-2]
                elif address.startswith("@"):
                    index = int(address[1:]) - 1
                    if not 0 <= index < len(links):
                        raise ValueError("Choose a link number shown on the page.")
                    address = links[index]
                if "://" not in address:
                    address = "https://" + address
                url, page, new_links = fetch(address)
                if request.strip() == b"G@back":
                    history.pop()
                elif not history or history[-1] != url:
                    history = (history + [url])[-32:]
                links = new_links
            except (ValueError, OSError, http.client.HTTPException, LookupError, subprocess.TimeoutExpired) as exc:
                page = ("Could not open page. " + str(exc)).encode("ascii", "replace")[:400]
            page = page.replace(b"\0", b" ") + b"\0"
            offset = 0
        elif request.strip() != b"+":
            continue
        block = page[offset:offset+8]
        if block:
            pipe.write(block)
            offset += len(block)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pipe", required=True)
    args = parser.parse_args()
    deadline = time.monotonic() + 90
    while True:
        try:
            pipe = open(args.pipe, "r+b", buffering=0)
            break
        except OSError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.25)
    with pipe:
        try:
            serve(pipe)
        except (BrokenPipeError, ConnectionResetError):
            pass
