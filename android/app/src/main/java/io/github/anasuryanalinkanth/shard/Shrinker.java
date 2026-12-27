package io.github.anasuryanalinkanth.shard;

import android.graphics.Bitmap;
import android.graphics.SurfaceTexture;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaExtractor;
import android.media.MediaFormat;
import android.media.MediaMetadataRetriever;
import android.media.MediaMuxer;
import android.opengl.EGL14;
import android.opengl.EGLConfig;
import android.opengl.EGLContext;
import android.opengl.EGLDisplay;
import android.opengl.EGLExt;
import android.opengl.EGLSurface;
import android.opengl.GLES11Ext;
import android.opengl.GLES20;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.SystemClock;
import android.util.Log;
import android.view.Surface;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.ShortBuffer;
import java.util.concurrent.Semaphore;
import java.util.concurrent.TimeUnit;

/**
 * Smaller copies of videos with the phone's own decoders and encoders. The
 * Rust core plans size and bitrates (rust/src/media/shrink) and calls
 * {@link #call}; this does what FFmpeg does on a computer. The sound is made
 * first, into a file of its own, and joined in while the picture is encoded.
 */
final class Shrinker {
    private static final long WAIT_US = 10_000;
    /** a decoder or encoder that does nothing for this long won't go on */
    private static final long STUCK_MS = 30_000;

    private static volatile double progress;
    private static volatile String cancelled = "";

    private Shrinker() {}

    /** Something to tell the person as it is. */
    private static final class Problem extends Exception {
        Problem(String text) {
            super(text);
        }
    }

    /** From Rust: a question and its argument as JSON; the answer as JSON, with "error" when it went wrong. */
    static String call(String what, String argument) {
        try {
            JSONObject a = new JSONObject(argument);
            switch (what) {
                case "codecs": return codecs().toString();
                case "facts": return facts(a.getString("input")).toString();
                case "picture": picture(a); break;
                case "encode":
                    try {
                        return encode(a).toString();
                    } catch (Over o) {
                        return new JSONObject().put("over", o.bytes).toString();
                    }
                case "progress": return new JSONObject().put("part", progress).toString();
                case "cancel": cancelled = a.getString("id"); break;
                default: throw new Problem("Unknown");
            }
            return "{}";
        } catch (Throwable e) { // codecs fail in every way there is, and nothing may reach Rust
            Log.w("SharD", "Shrinking: " + what, e);
            String text = e instanceof Problem ? e.getMessage() : "This phone couldn't do it (" + e.getClass().getSimpleName() + (e.getMessage() == null ? "" : ": " + e.getMessage()) + ")";
            try {
                return new JSONObject().put("error", text).toString();
            } catch (JSONException never) {
                return "{\"error\":\"\"}";
            }
        }
    }

    private static JSONObject codecs() throws JSONException {
        JSONArray found = new JSONArray();
        for (String[] c : new String[][] {{"h264", MediaFormat.MIMETYPE_VIDEO_AVC}, {"h265", MediaFormat.MIMETYPE_VIDEO_HEVC}}) {
            if (encoderFor(MediaFormat.createVideoFormat(c[1], 1280, 720)) != null) found.put(c[0]);
        }
        return new JSONObject().put("codecs", found);
    }

    private static String encoderFor(MediaFormat f) {
        return new MediaCodecList(MediaCodecList.REGULAR_CODECS).findEncoderForFormat(f);
    }

    /** Android's own encoder, which every phone has beside its video chip's. */
    private static String softEncoderFor(MediaFormat f) {
        String mime = f.getString(MediaFormat.KEY_MIME);
        for (MediaCodecInfo c : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
            String name = c.getName();
            boolean own = name.startsWith("c2.android.") || name.startsWith("OMX.google.");
            if (c.isEncoder() && own && java.util.Arrays.asList(c.getSupportedTypes()).contains(mime) && c.getCapabilitiesForType(mime).isFormatSupported(f)) return name;
        }
        return null;
    }

    // --- facts ---

    private static int track(MediaExtractor x, String kind) {
        for (int i = 0; i < x.getTrackCount(); i++) {
            if (String.valueOf(x.getTrackFormat(i).getString(MediaFormat.KEY_MIME)).startsWith(kind)) return i;
        }
        return -1;
    }

    private static double number(MediaFormat f, String key, double otherwise) {
        if (!f.containsKey(key)) return otherwise;
        try {
            return f.getInteger(key);
        } catch (ClassCastException e) {
            try {
                return f.getFloat(key);
            } catch (ClassCastException again) {
                return f.getLong(key);
            }
        }
    }

    private static MediaExtractor open(String path) throws Problem {
        MediaExtractor x = new MediaExtractor();
        try {
            x.setDataSource(path);
            return x;
        } catch (IOException | RuntimeException e) {
            x.release();
            throw new Problem("This phone can't read this kind of video. A computer with SharD may.");
        }
    }

    private static boolean hdr(MediaFormat f) {
        int transfer = (int) number(f, MediaFormat.KEY_COLOR_TRANSFER, 0);
        return transfer == MediaFormat.COLOR_TRANSFER_HLG || transfer == MediaFormat.COLOR_TRANSFER_ST2084;
    }

    private static JSONObject facts(String path) throws Exception {
        MediaExtractor x = open(path);
        try {
            int video = track(x, "video/");
            if (video < 0) throw new Problem("There is no video in this file.");
            MediaFormat v = x.getTrackFormat(video);
            String mime = v.getString(MediaFormat.KEY_MIME);
            if ("video/dolby-vision".equals(mime) || hdr(v)) {
                if (Build.VERSION.SDK_INT < 31) throw new Problem("This is an HDR video, and this phone can't convert its colors. SharD on a computer can.");
            }
            double width = number(v, MediaFormat.KEY_WIDTH, 0), height = number(v, MediaFormat.KEY_HEIGHT, 0);
            width *= number(v, "sar-width", 1) / Math.max(1, number(v, "sar-height", 1)); // pixels that aren't square
            if ((int) number(v, MediaFormat.KEY_ROTATION, 0) % 180 != 0) {
                double w = width;
                width = height;
                height = w;
            }
            int profile = (int) number(v, MediaFormat.KEY_PROFILE, 0);
            boolean eightBit = profile != MediaCodecInfo.CodecProfileLevel.AVCProfileHigh10 && profile != MediaCodecInfo.CodecProfileLevel.AVCProfileHigh422 && profile != MediaCodecInfo.CodecProfileLevel.AVCProfileHigh444;
            JSONObject out = new JSONObject()
                .put("duration", number(v, MediaFormat.KEY_DURATION, 0) / 1e6)
                .put("width", Math.round(width)).put("height", Math.round(height))
                .put("fps", rate(x, video))
                .put("codec", codecName(mime))
                .put("video_bps", number(v, MediaFormat.KEY_BIT_RATE, 0))
                .put("hdr", "video/dolby-vision".equals(mime) || hdr(v))
                .put("simple", eightBit);
            int audio = track(x, "audio/");
            if (audio >= 0) {
                MediaFormat a = x.getTrackFormat(audio);
                out.put("audio", new JSONObject().put("codec", codecName(a.getString(MediaFormat.KEY_MIME))).put("bps", number(a, MediaFormat.KEY_BIT_RATE, 0)));
            }
            return out;
        } finally {
            x.release();
        }
    }

    /** Frames a second over the first few seconds: phones film with a changing rate, and the file's own number can be missing. */
    private static double rate(MediaExtractor x, int video) {
        x.selectTrack(video);
        long first = Long.MAX_VALUE, last = Long.MIN_VALUE;
        int n = 0;
        do {
            long t = x.getSampleTime();
            if (t < 0) break;
            first = Math.min(first, t);
            last = Math.max(last, t);
            n++;
        } while (n < 300 && x.advance());
        x.unselectTrack(video);
        double fps = n > 1 && last > first ? (n - 1) * 1e6 / (last - first) : 30;
        return Math.min(fps, 240);
    }

    /** The names FFmpeg uses, which the core knows. */
    private static String codecName(String mime) {
        switch (String.valueOf(mime)) {
            case MediaFormat.MIMETYPE_VIDEO_AVC: return "h264";
            case MediaFormat.MIMETYPE_VIDEO_HEVC:
            case "video/dolby-vision": return "hevc";
            case MediaFormat.MIMETYPE_VIDEO_VP8: return "vp8";
            case MediaFormat.MIMETYPE_VIDEO_VP9: return "vp9";
            case "video/av01": return "av1";
            case MediaFormat.MIMETYPE_AUDIO_AAC: return "aac";
            case MediaFormat.MIMETYPE_AUDIO_MPEG: return "mp3";
            default: return String.valueOf(mime).replaceFirst("^.*/", "");
        }
    }

    private static void picture(JSONObject a) throws Exception {
        MediaMetadataRetriever r = new MediaMetadataRetriever();
        try {
            r.setDataSource(a.getString("input"));
            Bitmap b = r.getFrameAtTime((long) (a.getDouble("at") * 1e6));
            if (b == null) throw new Problem("No picture");
            Bitmap small = Bitmap.createScaledBitmap(b, 240, Math.max(1, 240 * b.getHeight() / b.getWidth()), true);
            try (FileOutputStream out = new FileOutputStream(a.getString("output"))) {
                small.compress(Bitmap.CompressFormat.JPEG, 80, out);
            }
        } finally {
            r.release();
        }
    }

    // --- the smaller copy ---

    /** Even the least this encoder does is far too much; {@code bytes} is what the video would have been. */
    private static final class Over extends Exception {
        final long bytes;
        Over(long bytes) {
            super("Too large");
            this.bytes = bytes;
        }
    }

    /**
     * Keeps the picture to its bytes while it is encoded. Encoders miss the
     * bitrate they are asked for by a tenth and more; this looks at what came
     * out so far and asks for what the rest may take. Chips have a least they
     * spend on a frame: when that is too much, {@link #every} second or third
     * frame is all they get, up to {@code most}. ios/Shrinker.swift has the same.
     */
    static final class Keeper {
        private final double room, seconds, planned, window;
        private final int most;
        private final boolean last;
        private double ask, gain = 1, since, heavy, rate, now;
        private long spent, before;
        private int steady;
        /** of so many frames, the encoder gets one */
        int every = 1;

        Keeper(double room, double seconds, double planned, int most, boolean last) {
            this.most = most;
            this.last = last;
            this.room = room;
            this.seconds = seconds;
            this.planned = ask = planned;
            window = Math.max(0.5, Math.min(5, seconds / 50));
        }

        /** After {@code bytes} for a frame at {@code t} seconds: the bitrate to ask for from here, 0 to leave it. */
        double after(double t, int bytes) {
            spent += bytes;
            now = t;
            double left = seconds - t;
            if (t - since < window || left < 0.3) return 0;
            double got = (spent - before) * 8 / (t - since);
            gain = Math.max(0.5, Math.min(8, 0.5 * gain + 0.5 * got / ask));
            since = t;
            before = spent;
            rate = rate == 0 ? got : 0.6 * rate + 0.4 * got;
            double target = Math.max(1, (room * 0.995 - spent) * 8 / left);
            thin(got, target);
            double next = Math.max(planned * 0.15, Math.min(planned * 1.5, target / gain));
            if (Math.abs(next - ask) < ask * 0.03) return 0;
            return ask = next;
        }

        private void thin(double got, double target) {
            steady++;
            heavy *= 0.98; // what was too much may have been one busy scene
            if (every < most && steady > 1 && got > target * 1.1 && ask < planned * 0.4) {
                every = Math.min(most, Math.max(every + 1, (int) (every * Math.min(3, got / target) * 0.8)));
                heavy = got;
                steady = 0;
            } else if (every > 1 && steady > 5 && heavy < target * 0.9) {
                every--;
                steady = 0;
            }
        }

        /** Whether the last moments have to do with the frame before: it is all used up. */
        boolean full() {
            return most > 1 && seconds - now < Math.max(0.8, seconds * 0.02) && spent > room * 0.997;
        }

        /** How large the picture will be when asking for less no longer helps and it is far over; 0 otherwise. */
        long hopeless(double t) {
            if (t < Math.max(3, Math.min(60, seconds * 0.1)) || ask > planned * 0.16 || every < most || most > 1 && steady < 4) return 0;
            double all = spent + rate * (seconds - t) / 8;
            // early on it has to be clearly too much, the rest can be calmer: more so with no other way left
            return all > room * (1.05 + (last ? 1.9 : 0.4) * Math.max(0, 0.5 - t / seconds)) ? (long) all : 0;
        }
    }

    /** One at a time; a stopped one that is still on its way out is waited for. */
    private static synchronized JSONObject encode(JSONObject a) throws Exception {
        progress = 0;
        File out = new File(a.getString("output"));
        File sound = new File(out.getPath() + ".sound");
        boolean whole = false;
        try {
            Job job = new Job(a);
            boolean heard = a.getDouble("audio_bps") > 0 && job.sound(sound);
            if (a.getBoolean("copy")) job.copyPicture(out, heard ? sound : null);
            else job.picture(out, heard ? sound : null);
            whole = true;
            return new JSONObject().put("frames", job.frames).put("with", job.with);
        } finally {
            sound.delete();
            if (!whole) out.delete();
        }
    }

    private static final class Job {
        final String id, input;
        final long from, to;
        final JSONObject a;
        int frames;
        String with = "";
        private long lastStep = SystemClock.elapsedRealtime();

        Job(JSONObject a) throws JSONException {
            this.a = a;
            id = a.getString("id");
            input = a.getString("input");
            from = (long) (a.getDouble("start") * 1e6);
            to = a.getBoolean("cut") ? from + (long) (a.getDouble("duration") * 1e6) : Long.MAX_VALUE;
        }

        /** Called all the time: ends a stopped job, and one that doesn't get on. */
        void turn(boolean moved) throws Problem {
            if (cancelled.equals(id)) throw new Problem("Stopped");
            long now = SystemClock.elapsedRealtime();
            if (moved) lastStep = now;
            else if (now - lastStep > STUCK_MS) throw new Problem("This phone's video encoder stopped answering. Try again, or choose a smaller picture.");
        }

        void at(double from, double share, long us) {
            progress = from + share * Math.max(0, Math.min(1, us / 1e6 / Math.max(0.001, a.optDouble("duration", 1))));
        }

        // --- sound ---

        /** The sound alone, as AAC in {@code out}; false when there is none this phone can play. */
        boolean sound(File out) throws Exception {
            MediaExtractor x = open(input);
            try {
                int t = track(x, "audio/");
                if (t < 0) return false;
                MediaFormat f = x.getTrackFormat(t);
                x.selectTrack(t);
                x.seekTo(from, MediaExtractor.SEEK_TO_CLOSEST_SYNC);
                double bps = number(f, MediaFormat.KEY_BIT_RATE, 1e9);
                boolean fine = MediaFormat.MIMETYPE_AUDIO_AAC.equals(f.getString(MediaFormat.KEY_MIME)) && bps <= a.getDouble("audio_bps") * 1.1;
                if (fine || a.getBoolean("copy")) copySound(x, f, out);
                else encodeSound(x, f, out);
                return true;
            } finally {
                x.release();
            }
        }

        private void copySound(MediaExtractor x, MediaFormat f, File out) throws Exception {
            MediaMuxer m = new MediaMuxer(out.getPath(), MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4);
            try {
                int track = m.addTrack(f);
                m.start();
                ByteBuffer b = ByteBuffer.allocateDirect(1 << 20);
                MediaCodec.BufferInfo i = new MediaCodec.BufferInfo();
                for (int n; (n = x.readSampleData(b, 0)) >= 0; x.advance()) {
                    long at = x.getSampleTime();
                    if (at >= to) break;
                    if (at >= from) {
                        i.set(0, n, at - from, MediaCodec.BUFFER_FLAG_KEY_FRAME);
                        m.writeSampleData(track, b, i);
                    }
                    turn(true);
                }
                m.stop();
            } finally {
                m.release();
            }
        }

        private void encodeSound(MediaExtractor x, MediaFormat f, File out) throws Exception {
            MediaCodec decoder = MediaCodec.createDecoderByType(f.getString(MediaFormat.KEY_MIME));
            MediaCodec encoder = null;
            MediaMuxer m = new MediaMuxer(out.getPath(), MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4);
            try {
                decoder.configure(f, null, null, 0);
                decoder.start();
                Mixer mix = null;
                int track = -1;
                long written = 0; // sound frames given to the encoder
                boolean fed = false, decoded = false, ended = false, done = false;
                ByteBuffer pcm = null; // what the encoder hasn't taken yet
                MediaCodec.BufferInfo i = new MediaCodec.BufferInfo();
                while (!done) {
                    boolean moved = false;
                    if (!fed) {
                        int in = decoder.dequeueInputBuffer(0);
                        if (in >= 0) {
                            int n = x.readSampleData(decoder.getInputBuffer(in), 0);
                            fed = n < 0 || x.getSampleTime() >= to;
                            decoder.queueInputBuffer(in, 0, fed ? 0 : n, fed ? 0 : x.getSampleTime(), fed ? MediaCodec.BUFFER_FLAG_END_OF_STREAM : 0);
                            x.advance();
                            moved = true;
                        }
                    }
                    if (!decoded && pcm == null) {
                        int o = decoder.dequeueOutputBuffer(i, WAIT_US);
                        if (o >= 0) {
                            decoded = (i.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0;
                            if (i.size > 0) {
                                if (mix == null) {
                                    mix = new Mixer(decoder.getOutputFormat(), a.getDouble("audio_bps") < 48_000);
                                    encoder = mix.encoder(a.getInt("audio_bps"));
                                }
                                ByteBuffer raw = decoder.getOutputBuffer(o);
                                raw.position(i.offset).limit(i.offset + i.size);
                                pcm = mix.mix(raw, i.presentationTimeUs, from, to);
                            }
                            decoder.releaseOutputBuffer(o, false);
                            moved = true;
                        }
                    }
                    if (encoder == null) {
                        if (decoded) throw new Problem("The sound of this video can't be read. Turn the sound off to go on.");
                        turn(moved);
                        continue;
                    }
                    if (pcm != null || (decoded && !ended)) {
                        int in = encoder.dequeueInputBuffer(0);
                        if (in >= 0) {
                            ByteBuffer b = encoder.getInputBuffer(in);
                            b.clear();
                            int n = 0;
                            if (pcm != null) {
                                n = Math.min(b.remaining(), pcm.remaining()) / mix.frame * mix.frame;
                                ByteBuffer some = pcm.duplicate();
                                some.limit(some.position() + n);
                                b.put(some);
                                pcm.position(pcm.position() + n);
                                if (!pcm.hasRemaining()) pcm = null;
                            } else {
                                ended = true;
                            }
                            encoder.queueInputBuffer(in, 0, n, written * 1_000_000 / mix.rate, ended ? MediaCodec.BUFFER_FLAG_END_OF_STREAM : 0);
                            written += n / mix.frame;
                            at(0, 0.1, written * 1_000_000 / mix.rate);
                            moved = true;
                        }
                    }
                    int o = encoder.dequeueOutputBuffer(i, 0);
                    if (o == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                        track = m.addTrack(encoder.getOutputFormat());
                        m.start();
                        moved = true;
                    } else if (o >= 0) {
                        if (i.size > 0 && (i.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0) m.writeSampleData(track, encoder.getOutputBuffer(o), i);
                        done = (i.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0;
                        encoder.releaseOutputBuffer(o, false);
                        moved = true;
                    }
                    turn(moved);
                }
                m.stop();
            } finally {
                decoder.release();
                if (encoder != null) encoder.release();
                m.release();
            }
        }

        // --- picture ---

        /** Writes the picture, and the sound beside it in the same order of time. */
        private final class Writer implements AutoCloseable {
            final MediaMuxer m;
            private final MediaExtractor sound;
            private final ByteBuffer b = ByteBuffer.allocateDirect(1 << 18);
            private final MediaCodec.BufferInfo i = new MediaCodec.BufferInfo();
            private int video, audio;

            Writer(File out, File heard) throws Exception {
                m = new MediaMuxer(out.getPath(), MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4);
                sound = heard == null ? null : open(heard.getPath());
            }

            void start(MediaFormat f) {
                video = m.addTrack(f);
                if (sound != null) {
                    audio = m.addTrack(sound.getTrackFormat(0));
                    sound.selectTrack(0);
                }
                m.start();
            }

            void frame(ByteBuffer data, MediaCodec.BufferInfo info) {
                soundUntil(info.presentationTimeUs);
                m.writeSampleData(video, data, info);
            }

            private void soundUntil(long us) {
                if (sound == null) return;
                while (sound.getSampleTime() >= 0 && sound.getSampleTime() <= us) {
                    b.clear();
                    int n = sound.readSampleData(b, 0);
                    if (n < 0) return;
                    i.set(0, n, sound.getSampleTime(), MediaCodec.BUFFER_FLAG_KEY_FRAME);
                    m.writeSampleData(audio, b, i);
                    sound.advance();
                }
            }

            void finish() {
                soundUntil(Long.MAX_VALUE);
                m.stop();
            }

            @Override
            public void close() {
                if (sound != null) sound.release();
                m.release();
            }
        }

        /** It fits already: the same picture in a new file, which leaves out where and when it was filmed. */
        void copyPicture(File out, File sound) throws Exception {
            MediaExtractor x = open(input);
            try (Writer w = new Writer(out, sound)) {
                int t = track(x, "video/");
                MediaFormat f = x.getTrackFormat(t);
                x.selectTrack(t);
                w.m.setOrientationHint((int) number(f, MediaFormat.KEY_ROTATION, 0));
                w.start(f);
                ByteBuffer b = ByteBuffer.allocateDirect((int) Math.max(4 << 20, number(f, MediaFormat.KEY_MAX_INPUT_SIZE, 0)));
                MediaCodec.BufferInfo i = new MediaCodec.BufferInfo();
                for (int n; (n = x.readSampleData(b, 0)) >= 0; x.advance()) {
                    i.set(0, n, x.getSampleTime(), (x.getSampleFlags() & MediaExtractor.SAMPLE_FLAG_SYNC) != 0 ? MediaCodec.BUFFER_FLAG_KEY_FRAME : 0);
                    w.frame(b, i);
                    at(0, 1, i.presentationTimeUs);
                    turn(true);
                }
                w.finish();
            } finally {
                x.release();
            }
        }

        /**
         * What the encoder is asked for. At a steady rate where it can: with a
         * varying one Android 12 and later give a video more bits than it was
         * promised, to keep it from looking poor, and it misses its size.
         */
        private MediaFormat wanted(MediaCodec c, String mime) throws JSONException {
            MediaFormat f = MediaFormat.createVideoFormat(mime, a.getInt("width"), a.getInt("height"));
            f.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
            f.setInteger(MediaFormat.KEY_BIT_RATE, (int) a.getDouble("video_bps"));
            f.setInteger(MediaFormat.KEY_FRAME_RATE, (int) Math.max(1, Math.round(a.getDouble("fps"))));
            // whole pictures are the largest: fewer where every byte counts
            f.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, a.optInt("thin", 1) > 1 ? 10 : 4);
            int steady = MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR;
            if (c.getCodecInfo().getCapabilitiesForType(mime).getEncoderCapabilities().isBitrateModeSupported(steady)) f.setInteger(MediaFormat.KEY_BITRATE_MODE, steady);
            // as coarse as it takes: some chips stop earlier by themselves
            if (Build.VERSION.SDK_INT >= 31) f.setInteger(MediaFormat.KEY_VIDEO_QP_MAX, 51);
            f.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709);
            f.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED);
            f.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO);
            return f;
        }

        private MediaCodec videoEncoder() throws Exception {
            String mime = "h265".equals(a.getString("codec")) ? MediaFormat.MIMETYPE_VIDEO_HEVC : MediaFormat.MIMETYPE_VIDEO_AVC;
            MediaFormat size = MediaFormat.createVideoFormat(mime, a.getInt("width"), a.getInt("height"));
            String name = a.optBoolean("soft") ? softEncoderFor(size) : null;
            if (name == null) name = encoderFor(size);
            if (name == null) throw new Problem("This phone can't make a video of this size. Choose a smaller picture.");
            if (mime.equals(MediaFormat.MIMETYPE_VIDEO_AVC)) {
                // the better kind of H.264, where the encoder takes it
                MediaCodec c = MediaCodec.createByCodecName(name);
                MediaFormat high = wanted(c, mime);
                high.setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileHigh);
                high.setInteger(MediaFormat.KEY_LEVEL, MediaCodecInfo.CodecProfileLevel.AVCLevel51);
                try {
                    c.configure(high, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
                    return c;
                } catch (RuntimeException e) {
                    c.release();
                }
            }
            MediaCodec c = MediaCodec.createByCodecName(name);
            try {
                c.configure(wanted(c, mime), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
                return c;
            } catch (RuntimeException e) {
                c.release();
                throw e;
            }
        }

        private void keep(Keeper k, MediaCodec encoder, double t, int bytes, double heard) throws Over {
            double bps = k.after(t, bytes);
            if (bps > 0) {
                Bundle b = new Bundle();
                b.putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, (int) bps);
                Log.d("SharD", String.format(java.util.Locale.ROOT, "Shrinking: %.1f s, %d of %.0f bytes, now %.0f bits a second, 1 of %d frames", t, k.spent, k.room, bps, k.every));
                encoder.setParameters(b);
            }
            long all = k.hopeless(t);
            if (all > 0) throw new Over(all + (long) heard);
        }

        void picture(File out, File sound) throws Exception {
            MediaExtractor x = open(input);
            MediaCodec decoder = null, encoder = null;
            Painter paint = null;
            try (Writer w = new Writer(out, sound)) {
                int t = track(x, "video/");
                MediaFormat f = x.getTrackFormat(t);
                x.selectTrack(t);
                x.seekTo(from, MediaExtractor.SEEK_TO_PREVIOUS_SYNC);
                int turned = (int) number(f, MediaFormat.KEY_ROTATION, 0);
                f.setInteger(MediaFormat.KEY_ROTATION, 0); // Painter does it: decoders differ in what they make of it
                boolean hdr = a.getBoolean("hdr");
                if (hdr && Build.VERSION.SDK_INT >= 31) f.setInteger(MediaFormat.KEY_COLOR_TRANSFER_REQUEST, MediaFormat.COLOR_TRANSFER_SDR_VIDEO);

                if ("video/dolby-vision".equals(f.getString(MediaFormat.KEY_MIME)) && new MediaCodecList(MediaCodecList.REGULAR_CODECS).findDecoderForFormat(f) == null) {
                    f.setString(MediaFormat.KEY_MIME, MediaFormat.MIMETYPE_VIDEO_HEVC); // phones' Dolby Vision is HLG video underneath
                }

                encoder = videoEncoder();
                paint = new Painter(encoder.createInputSurface(), a.getInt("width"), a.getInt("height"), turned);
                encoder.start();
                with = encoder.getName();
                Log.d("SharD", "Shrinking with " + with + ", " + encoder.getOutputFormat());
                decoder = MediaCodec.createDecoderByType(f.getString(MediaFormat.KEY_MIME));
                decoder.configure(f, paint.surface, null, 0);
                if (hdr && (Build.VERSION.SDK_INT < 31 || number(decoder.getInputFormat(), MediaFormat.KEY_COLOR_TRANSFER_REQUEST, 0) != MediaFormat.COLOR_TRANSFER_SDR_VIDEO)) {
                    throw new Problem("This is an HDR video, and this phone can't convert its colors. SharD on a computer can.");
                }
                decoder.start();

                double seconds = a.getDouble("duration"), heard = sound == null ? 0 : sound.length();
                Keeper keeper = a.has("room") ? new Keeper(a.getDouble("room") - heard, seconds, a.getDouble("video_bps"), a.optInt("thin", 1), a.optBoolean("soft")) : null;
                double gap = 1e6 / a.getDouble("fps"), next = 0; // when the next frame is due
                double first = sound == null ? 0 : 0.1;
                boolean fed = false, decoded = false, done = false;
                MediaCodec.BufferInfo i = new MediaCodec.BufferInfo();
                while (!done) {
                    boolean moved = false;
                    // out of the encoder first: it takes no new frame while it is full
                    int o = encoder.dequeueOutputBuffer(i, decoded ? WAIT_US : 0);
                    if (o == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                        w.start(encoder.getOutputFormat());
                        moved = true;
                    } else if (o >= 0) {
                        if (i.size > 0 && (i.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0) {
                            w.frame(encoder.getOutputBuffer(o), i);
                            at(first, 1 - first, i.presentationTimeUs);
                            if (keeper != null) keep(keeper, encoder, i.presentationTimeUs / 1e6, i.size, heard);
                        }
                        done = (i.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0;
                        encoder.releaseOutputBuffer(o, false);
                        turn(true);
                        continue;
                    }
                    if (!fed) {
                        int in = decoder.dequeueInputBuffer(0);
                        if (in >= 0) {
                            int n = x.readSampleData(decoder.getInputBuffer(in), 0);
                            fed = n < 0;
                            decoder.queueInputBuffer(in, 0, fed ? 0 : n, fed ? 0 : x.getSampleTime(), fed ? MediaCodec.BUFFER_FLAG_END_OF_STREAM : 0);
                            x.advance();
                            moved = true;
                        }
                    }
                    if (!decoded) {
                        o = decoder.dequeueOutputBuffer(i, WAIT_US);
                        if (o >= 0) {
                            long at = i.presentationTimeUs - from;
                            decoded = (i.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0 || i.presentationTimeUs >= to;
                            // frames come a little early or late: half a gap is still on time
                            boolean wanted = i.size > 0 && at >= 0 && i.presentationTimeUs < to && at >= next - gap / 2 && (keeper == null || !keeper.full());
                            decoder.releaseOutputBuffer(o, wanted);
                            if (wanted) {
                                paint.frame(at);
                                frames++;
                                next = Math.max(next + gap, at - gap / 2) + (keeper == null ? 0 : gap * (keeper.every - 1));
                            }
                            if (decoded) encoder.signalEndOfInputStream();
                            moved = true;
                        }
                    }
                    turn(moved);
                }
                w.finish();
            } finally {
                if (decoder != null) decoder.release();
                if (encoder != null) encoder.release();
                if (paint != null) paint.close();
                x.release();
            }
        }
    }

    /** Decoded sound as the AAC encoder gets it: one or two channels, at a rate it knows. */
    private static final class Mixer {
        final int in, channels, every, rate, frame;
        private final int sourceRate;
        private final boolean floats;

        Mixer(MediaFormat f, boolean mono) {
            in = f.getInteger(MediaFormat.KEY_CHANNEL_COUNT);
            channels = mono ? 1 : Math.min(2, in);
            sourceRate = f.getInteger(MediaFormat.KEY_SAMPLE_RATE);
            every = (sourceRate + 47_999) / 48_000; // 96 kHz and the like: averaged down
            rate = sourceRate / every;
            frame = channels * 2;
            floats = number(f, MediaFormat.KEY_PCM_ENCODING, 2) == 4; // AudioFormat.ENCODING_PCM_FLOAT
        }

        MediaCodec encoder(int bps) throws IOException {
            MediaFormat f = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, rate, channels);
            f.setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC);
            f.setInteger(MediaFormat.KEY_BIT_RATE, bps);
            f.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 1 << 16);
            MediaCodec c = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC);
            c.configure(f, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
            c.start();
            return c;
        }

        /** Front left, front right, center, bass, then the ones behind, left and right in turn. */
        private float part(int from, int to) {
            if (in == 1) return 1;
            if (channels == 1 && in == 2) return 0.5f;
            boolean center = in >= 3 && from == 2, bass = in >= 6 && from == 3;
            if (bass) return 0;
            float loud = center ? 0.35f : from < 2 ? 0.5f : 0.3f;
            if (channels == 1) return loud / 1.5f;
            if (in == 2) return from == to ? 1 : 0;
            return center || from % 2 == to ? loud : 0;
        }

        /** The part between {@code from} and {@code to} of a decoded piece that starts at {@code at}, or null. */
        ByteBuffer mix(ByteBuffer raw, long at, long from, long to) {
            raw.order(ByteOrder.nativeOrder());
            int frames = raw.remaining() / (in * (floats ? 4 : 2)), base = raw.position();
            long skip = Math.max(0, (from - at) * sourceRate / 1_000_000);
            long end = to == Long.MAX_VALUE ? frames : Math.min(frames, (to - at) * sourceRate / 1_000_000);
            int count = (int) Math.max(0, (end - skip) / every);
            if (count == 0) return null;
            float[] gain = new float[in * channels];
            for (int s = 0; s < in; s++) for (int c = 0; c < channels; c++) gain[s * channels + c] = part(s, c);
            ByteBuffer out = ByteBuffer.allocateDirect(count * frame).order(ByteOrder.nativeOrder());
            ShortBuffer to16 = out.asShortBuffer();
            for (int n = 0; n < count; n++) {
                for (int c = 0; c < channels; c++) {
                    float sum = 0;
                    for (int k = 0; k < every; k++) {
                        int frameAt = (int) (skip + (long) n * every + k) * in;
                        for (int s = 0; s < in; s++) {
                            float v = floats ? raw.getFloat(base + (frameAt + s) * 4) * 32767 : raw.getShort(base + (frameAt + s) * 2);
                            sum += v * gain[s * channels + c];
                        }
                    }
                    to16.put((short) Math.max(-32768, Math.min(32767, sum / every)));
                }
            }
            return out;
        }
    }

    /** Draws decoded frames, turned upright and scaled, onto what the encoder films. */
    private static final class Painter {
        final Surface surface;
        private final Surface target;
        private final SurfaceTexture texture;
        private final HandlerThread thread = new HandlerThread("shard-frames");
        private final Semaphore ready = new Semaphore(0);
        private final float[] matrix = new float[16];
        private EGLDisplay display = EGL14.EGL_NO_DISPLAY;
        private EGLContext context = EGL14.EGL_NO_CONTEXT;
        private EGLSurface window = EGL14.EGL_NO_SURFACE;
        private final int matrixAt;

        private static final String VERTEX = "attribute vec2 at; uniform mat2 turn; uniform mat4 crop; varying vec2 where;"
            + "void main() { gl_Position = vec4(turn * at, 0.0, 1.0); where = (crop * vec4(at * 0.5 + 0.5, 0.0, 1.0)).xy; }";
        // four looks for each new pixel: scaled down a lot, one would skip lines and flicker
        private static final String FRAGMENT = "#extension GL_OES_EGL_image_external : require\n"
            + "precision highp float; uniform samplerExternalOES film; uniform vec2 pixel; varying vec2 where;"
            + "void main() { vec2 o = vec2(pixel.x, -pixel.y); gl_FragColor = 0.25 * (texture2D(film, where + pixel) + texture2D(film, where - pixel) + texture2D(film, where + o) + texture2D(film, where - o)); }";

        Painter(Surface target, int width, int height, int turned) throws Problem {
            this.target = target;
            display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY);
            int[] version = new int[2], n = new int[1];
            EGL14.eglInitialize(display, version, 0, version, 1);
            EGLConfig[] configs = new EGLConfig[1];
            int recordable = 0x3142; // EGL_RECORDABLE_ANDROID
            EGL14.eglChooseConfig(display, new int[] {EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8, EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT, recordable, 1, EGL14.EGL_NONE}, 0, configs, 0, 1, n, 0);
            if (n[0] < 1) throw new Problem("This phone's graphics can't make videos.");
            context = EGL14.eglCreateContext(display, configs[0], EGL14.EGL_NO_CONTEXT, new int[] {EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE}, 0);
            window = EGL14.eglCreateWindowSurface(display, configs[0], target, new int[] {EGL14.EGL_NONE}, 0);
            if (!EGL14.eglMakeCurrent(display, window, window, context)) throw new Problem("This phone's graphics can't make videos.");

            int program = GLES20.glCreateProgram();
            GLES20.glAttachShader(program, shader(GLES20.GL_VERTEX_SHADER, VERTEX));
            GLES20.glAttachShader(program, shader(GLES20.GL_FRAGMENT_SHADER, FRAGMENT));
            GLES20.glLinkProgram(program);
            GLES20.glUseProgram(program);
            GLES20.glViewport(0, 0, width, height);
            ByteBuffer corners = ByteBuffer.allocateDirect(32).order(ByteOrder.nativeOrder());
            corners.asFloatBuffer().put(new float[] {-1, -1, 1, -1, -1, 1, 1, 1});
            int at = GLES20.glGetAttribLocation(program, "at");
            GLES20.glEnableVertexAttribArray(at);
            GLES20.glVertexAttribPointer(at, 2, GLES20.GL_FLOAT, false, 8, corners);
            // clockwise by quarter turns, column by column
            int quarter = ((turned / 90) % 4 + 4) % 4;
            float cos = new float[] {1, 0, -1, 0}[quarter], sin = new float[] {0, 1, 0, -1}[quarter];
            GLES20.glUniformMatrix2fv(GLES20.glGetUniformLocation(program, "turn"), 1, false, new float[] {cos, -sin, sin, cos}, 0);
            boolean side = quarter % 2 == 1;
            GLES20.glUniform2f(GLES20.glGetUniformLocation(program, "pixel"), 0.25f / (side ? height : width), 0.25f / (side ? width : height));
            matrixAt = GLES20.glGetUniformLocation(program, "crop");

            int[] name = new int[1];
            GLES20.glGenTextures(1, name, 0);
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, name[0]);
            for (int filter : new int[] {GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_TEXTURE_MAG_FILTER}) GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, filter, GLES20.GL_LINEAR);
            for (int wrap : new int[] {GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_TEXTURE_WRAP_T}) GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, wrap, GLES20.GL_CLAMP_TO_EDGE);
            texture = new SurfaceTexture(name[0]);
            thread.start();
            texture.setOnFrameAvailableListener(t -> ready.release(), new Handler(thread.getLooper()));
            surface = new Surface(texture);
        }

        private static int shader(int kind, String text) throws Problem {
            int s = GLES20.glCreateShader(kind);
            GLES20.glShaderSource(s, text);
            GLES20.glCompileShader(s);
            int[] ok = new int[1];
            GLES20.glGetShaderiv(s, GLES20.GL_COMPILE_STATUS, ok, 0);
            if (ok[0] == 0) throw new Problem("This phone's graphics can't make videos: " + GLES20.glGetShaderInfoLog(s));
            return s;
        }

        /** The frame the decoder has just given out, shown at {@code us}. */
        void frame(long us) throws Exception {
            if (!ready.tryAcquire(10, TimeUnit.SECONDS)) throw new Problem("This phone's video decoder stopped answering. Try again.");
            texture.updateTexImage();
            texture.getTransformMatrix(matrix);
            GLES20.glUniformMatrix4fv(matrixAt, 1, false, matrix, 0);
            GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4);
            EGLExt.eglPresentationTimeANDROID(display, window, us * 1000);
            if (!EGL14.eglSwapBuffers(display, window)) throw new Problem("This phone's video encoder stopped. Try again.");
        }

        void close() {
            thread.quitSafely();
            surface.release();
            texture.release();
            EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT);
            EGL14.eglDestroySurface(display, window);
            EGL14.eglDestroyContext(display, context);
            EGL14.eglReleaseThread();
            target.release();
        }
    }
}
