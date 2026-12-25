package io.github.anasuryanalinkanth.shard;

/** The Rust core (rust/android/src/lib.rs). */
final class Native {
    static {
        System.loadLibrary("shard_android");
    }

    private Native() {}

    /** Start SharD's local server with its data in {@code dir}, once per process; the page to show. */
    static native String start(String dir);

    /** {"busy": transfers running, "track": null or {"title", "artist", "playing"}} */
    static native String status();
}
