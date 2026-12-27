"""Single files of a large zip archive on a server, by requests for parts of it."""
import functools
import io
import shutil
import time
import urllib.error
import urllib.request
import zipfile

BLOCK = 1 << 20
TRIES = 4


def request(url, **settings):
    for left in reversed(range(TRIES)):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, **settings), timeout=60) as answer:
                return answer.status, answer.headers, answer.read()
        except (urllib.error.URLError, TimeoutError, ConnectionError):
            if not left:
                raise
            time.sleep(2)


class Remote(io.RawIOBase):
    def __init__(self, url):
        super().__init__()
        if not url.startswith("https://"):
            raise ValueError("only https")
        self.url, self.at = url, 0
        self.size = int(request(url, method="HEAD")[1]["Content-Length"])

    def readable(self):
        return True

    def seekable(self):
        return True

    def tell(self):
        return self.at

    def seek(self, offset, whence=io.SEEK_SET):
        self.at = max(0, offset + (0, self.at, self.size)[whence])
        return self.at

    def readinto(self, buffer):
        end = min(self.at + len(buffer), self.size)
        if end <= self.at:
            return 0
        status, _, data = request(self.url, headers={"Range": f"bytes={self.at}-{end - 1}"})
        # Without support for parts the answer would be the whole archive.
        if status != 206 or len(data) != end - self.at:
            raise ValueError("the server did not send the part")
        buffer[:len(data)] = data
        self.at = end
        return len(data)


@functools.cache
def archive(url):
    """The archive and its files by their base name."""
    file = zipfile.ZipFile(io.BufferedReader(Remote(url), BLOCK))
    return file, {info.filename.rpartition("/")[2]: info for info in file.infolist() if not info.is_dir()}


def extract(url, name, out):
    file, members = archive(url)
    if name not in members:
        raise ValueError(f"no {name} in the archive")
    # This also compares the checksum.
    with file.open(members[name]) as source, out.open("wb") as target:
        shutil.copyfileobj(source, target, BLOCK)
