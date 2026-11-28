"""Transfer speed: rate limits, parallel pieces, batched download links, speed and ETA."""

from __future__ import annotations

import os
import threading
import time

from app.services.chunking import split_file
from app.services.encryption import Keyring
from app.services.reconstruction import restore_resumable
from app.storage.discord import DiscordStorageAdapter, _url_expiry
from app.storage.ratelimit import AdaptiveConcurrency, RateLimiter
from tests.fake_discord import TOKEN, FakeDiscord
from tests.sim_network import NetModel, SimNetwork


class FakeClock:
    def __init__(self):
        self.t = 100.0
        self.slept = []

    def now(self):
        return self.t

    def sleep(self, s):
        self.slept.append(round(s, 3))
        self.t += s


def test_rate_limiter_waits_for_bucket_reset_from_headers():
    c = FakeClock()
    lim = RateLimiter(clock=c.now, sleep=c.sleep)
    lim.acquire("POST /x")  # nothing known yet: go
    lim.update("POST /x", {"X-RateLimit-Remaining": "1", "X-RateLimit-Reset-After": "2.5"})
    lim.acquire("POST /x")  # one left
    assert c.slept == []
    lim.acquire("POST /x")  # bucket empty until the reset
    assert c.slept == [2.5]
    lim.acquire("GET /y")  # other routes aren't held up
    assert c.slept == [2.5]
    lim.limited("GET /y", 1.25)
    lim.acquire("GET /y")
    assert c.slept == [2.5, 1.25]
    lim.limited("GET /z", 3.0, is_global=True)
    lim.acquire("POST /other")  # a global limit holds every route
    assert c.slept[-1] == 3.0


def test_adaptive_concurrency_halves_on_429_and_grows_back():
    a = AdaptiveConcurrency(start=4, low=1, high=8, grow_after=2)
    a.on_limited()
    assert a.limit == 2
    a.on_limited()
    a.on_limited()
    assert a.limit == 1
    for _ in range(4):
        a.on_success()
    assert a.limit == 3
    active, peak = [0], [0]
    lock = threading.Lock()

    def work():
        with a.slot():
            with lock:
                active[0] += 1
                peak[0] = max(peak[0], active[0])
            time.sleep(0.02)
            with lock:
                active[0] -= 1

    ts = [threading.Thread(target=work) for _ in range(9)]
    [t.start() for t in ts]
    [t.join() for t in ts]
    assert peak[0] <= 3


def _setup(tmp_path, model=None):
    fake = FakeDiscord()
    net = SimNetwork(fake, model or NetModel(latency=0.02, up_per_conn=4e6, up_total=40e6,
                                            down_per_conn=4e6, down_total=40e6, post_limit=50))
    ch = fake.add_channel("shard-storage")
    adapter = DiscordStorageAdapter(TOKEN, ch, 300_000, client=net.api(), cdn_client=net.cdn())
    return fake, net, adapter


def test_pieces_upload_and_download_in_parallel_and_survive_429s(tmp_path):
    fake, net, adapter = _setup(tmp_path, NetModel(latency=0.02, up_per_conn=4e6, up_total=40e6,
                                                   down_per_conn=4e6, down_total=40e6,
                                                   post_limit=3, post_window=0.3))
    data = os.urandom(2_400_000)
    src = tmp_path / "big.bin"
    src.write_bytes(data)
    kr = Keyring(tmp_path / "k")
    m = split_file(src, adapter, 200_000, master=kr.primary, file_uid="a" * 32)
    assert len(m.chunks) == 12 and [c.sequence for c in m.chunks] == list(range(12))
    assert net.stats.max_parallel >= 2  # pieces really did overlap
    posts_429 = net.stats.limited
    lim_waited = adapter.limiter.waited
    assert lim_waited > 0 or posts_429 > 0  # the 3-per-0.3 s limit was met and respected

    gets_before = net.stats.by_route.get("GET /channels/{id}/messages/{id}", 0)
    adapter._urls.clear()  # as if on another day: links must be fetched again
    out = restore_resumable(m, adapter, tmp_path / "out.part", keyring=kr)
    assert out.read_bytes() == data
    # links came from one or two list calls, not one lookup per piece
    assert net.stats.by_route.get("GET /channels/{id}/messages/{id}", 0) == gets_before
    assert net.stats.by_route.get("GET /channels/{id}/messages", 0) <= 2


def test_stale_cached_link_is_refreshed(tmp_path):
    fake, net, adapter = _setup(tmp_path)
    ref = adapter.put(b"hello" * 100)
    adapter._remember_url(ref, "https://cdn.discordapp.com/attachments/1/2/gone.bin")
    assert adapter.get(ref) == b"hello" * 100  # 404 on the stale link, then a fresh lookup


def test_streamed_read_back_hash(tmp_path):
    import hashlib

    fake, net, adapter = _setup(tmp_path)
    ref = adapter.put(b"hello" * 100)
    want = hashlib.sha256(b"hello" * 100).hexdigest()
    assert adapter.sha256_of(ref) == want
    adapter._remember_url(ref, "https://cdn.discordapp.com/attachments/1/2/gone.bin")
    assert adapter.sha256_of(ref) == want  # stale link: looked up again


def test_url_expiry_reads_discord_ex_param():
    when = int(time.time()) + 3600
    assert abs(_url_expiry(f"https://cdn.discordapp.com/a/b/c.bin?ex={when:x}&is=1&hm=2") - when) < 1
    assert _url_expiry("https://cdn.discordapp.com/a/b/c.bin") > time.time()


def test_failed_parallel_upload_leaves_no_orphans(tmp_path):
    fake, net, adapter = _setup(tmp_path)
    src = tmp_path / "f.bin"
    src.write_bytes(os.urandom(1_000_000))
    real_put, calls = adapter.put, [0]

    def flaky(blob):
        calls[0] += 1
        if calls[0] == 4:
            from app.storage.base import StorageError
            raise StorageError("refused")
        return real_put(blob)

    adapter.put = flaky
    try:
        split_file(src, adapter, 100_000)
    except Exception:
        pass
    else:
        raise AssertionError("expected the upload to fail")
    assert all(not msgs for msgs in fake.channels.values())


def test_transfer_reports_speed_and_eta(tmp_path):
    from tests.test_activity import _lib

    lib = _lib(tmp_path)
    tm = lib.transfers
    from app.services.transfers import Job

    job = Job(id="j" * 32, kind="download", name="x", size=10_000_000, file_id="f" * 32, state="running")
    tm._jobs[job.id] = job
    tm._sample(job)
    time.sleep(0.05)
    job.done_bytes = 2_000_000
    tm._sample(job)
    pub = tm.get(job.id)
    assert pub["speed"] > 1_000_000 and pub["eta"] > 0
    job.state = "queued"
    assert tm.get(job.id)["speed"] is None
