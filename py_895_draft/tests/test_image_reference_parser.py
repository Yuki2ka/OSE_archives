from __future__ import annotations

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread

from src.chatml_parser import START, END, parse
from src.image_reference_parser import assign_stable_image_ids, find_image_references
from src.projections import ImageCodec


PNG_1X1 = b"\x89PNG\r\n\x1a\n" + b"\x00\x00\x00\rIHDR" + b"\x00\x00\x00\x01\x00\x00\x00\x01"


def test_parser_recognizes_incomplete_data_header_web_and_path_references():
    document = "\n".join((
        f"{START}user",
        "data:image/webp;base64,",
        "![remote](https://images.example.test/picture.png)",
        "assets/local.webp",
        END,
    ))
    tree = parse(document)
    images = tree["images"]

    assert [image["kind"] for image in images] == ["data", "url", "path"]
    assert [image["source"] for image in images] == [
        "data:image/webp;base64,",
        "https://images.example.test/picture.png",
        "assets/local.webp",
    ]
    assert all(image["messageId"] == tree["messages"][0]["id"] for image in images)
    for image in images:
        assert document[image["start"]:image["end"]] == image["source"]


def test_standalone_absolute_path_requires_a_known_image_extension():
    assert find_image_references("/1111") == []
    images = find_image_references("/mnt/camera/imported-image.webp")
    assert images[0]["kind"] == "path"
    assert images[0]["source"] == "/mnt/camera/imported-image.webp"


def test_image_ids_survive_a_path_to_base64_replacement():
    first = find_image_references("assets/photo.png")
    second = find_image_references("data:image/png;base64,AAAA")
    stable = assign_stable_image_ids(first, second)
    assert stable[0]["id"] == first[0]["id"]


def test_windows_drive_reference_is_not_misparsed_as_a_url_scheme(tmp_path):
    codec = ImageCodec(tmp_path)
    # On Windows this resolves to the drive path. On non-Windows CI it remains
    # a local candidate under the root, but crucially it is not rejected as a
    # fake URL scheme named "z".
    codec.resolve_local_reference(r"Z:\\1\\1.webp")


def test_image_codec_reads_existing_absolute_local_file_outside_working_root(tmp_path):
    root = tmp_path / "working"
    external = tmp_path / "outside.png"
    external.write_bytes(PNG_1X1)

    codec = ImageCodec(root)
    assert codec.read(str(external)) == ("image/png", PNG_1X1)


def test_image_codec_fetches_and_caches_remote_images(tmp_path):
    class Handler(BaseHTTPRequestHandler):
        requests = 0

        def do_GET(self):
            type(self).requests += 1
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.send_header("Content-Length", str(len(PNG_1X1)))
            self.end_headers()
            self.wfile.write(PNG_1X1)

        def log_message(self, format, *args):
            return

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        url = f"http://127.0.0.1:{server.server_port}/image"
        codec = ImageCodec(tmp_path)
        assert codec.read(url) == ("image/png", PNG_1X1)
        assert codec.read(url) == ("image/png", PNG_1X1)
        assert Handler.requests == 1
    finally:
        server.shutdown()
        thread.join(timeout=2)
        server.server_close()
