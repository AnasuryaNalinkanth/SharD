package io.github.anasuryanalinkanth.shard;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.graphics.drawable.Icon;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import android.util.Log;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Keeps SharD running while something should go on without its window: a
 * transfer, music, or a sign-in happening in the browser. Android requires a
 * notification for that; with music it carries the player's buttons, which the
 * lock screen and headsets use too. It ends by itself when there is nothing left.
 */
public final class BackgroundService extends Service {
    private static final String CHANNEL = "background";
    private static final int NOTIFICATION = 1;
    private static final long CHECK_MS = 2_000;
    /** between two transfers, or two files of an upload */
    private static final long PAUSE_MS = 15_000;
    /** paused music keeps its buttons for a while */
    private static final long PAUSED_MUSIC_MS = 5 * 60_000;

    /** said by the page */
    static volatile boolean playing;
    static volatile boolean working;
    static volatile long signingInUntil;

    private static boolean running;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private final Runnable check = this::check;
    private MediaSession session;
    private PowerManager.WakeLock awake;
    private long lastActive;
    private String shown = "";

    /** Called while the window can still be seen: Android refuses it later. */
    static void startIfNeeded(Context context) {
        if (running || !(playing || working || signingIn() || status().optBoolean("busy"))) return;
        try {
            context.startForegroundService(new Intent(context, BackgroundService.class));
        } catch (IllegalStateException e) {
            Log.w("SharD", "Android won't let SharD work in the background now", e);
        }
    }

    private static boolean signingIn() {
        return System.currentTimeMillis() < signingInUntil;
    }

    private static JSONObject status() {
        try {
            return new JSONObject(Native.status());
        } catch (JSONException e) {
            return new JSONObject();
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onCreate() {
        running = true;
        NotificationChannel channel = new NotificationChannel(CHANNEL, "Transfers and music", NotificationManager.IMPORTANCE_LOW);
        channel.setShowBadge(false);
        getSystemService(NotificationManager.class).createNotificationChannel(channel);
        awake = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "SharD:background");
        awake.setReferenceCounted(false);
        session = new MediaSession(this, "SharD");
        session.setCallback(new MediaSession.Callback() {
            @Override
            public void onPlay() {
                if (!playing) media("toggle");
            }

            @Override
            public void onPause() {
                if (playing) media("toggle");
            }

            @Override
            public void onSkipToNext() {
                media("next");
            }

            @Override
            public void onSkipToPrevious() {
                media("prev");
            }
        });
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int id) {
        String command = intent == null ? null : intent.getAction();
        if (command != null) media(command);
        lastActive = System.currentTimeMillis();
        shown = ""; // each start has to show the notification
        handler.removeCallbacks(check);
        check();
        return START_NOT_STICKY;
    }

    private static void media(String command) {
        if (MainActivity.current != null) MainActivity.current.media(command);
    }

    private void check() {
        JSONObject status = status();
        JSONObject track = MainActivity.current == null ? null : status.optJSONObject("track");
        boolean transfers = working || status.optBoolean("busy");
        long now = System.currentTimeMillis();
        if (playing || transfers || signingIn()) {
            lastActive = now;
            awake.acquire(60_000); // renewed by the next check
        }
        show(track, transfers);
        if (now - lastActive > (track == null ? PAUSE_MS : PAUSED_MUSIC_MS)) {
            stopSelf();
            return;
        }
        handler.postDelayed(check, CHECK_MS);
    }

    private void show(JSONObject track, boolean transfers) {
        String state = track + " " + transfers + " " + playing;
        if (state.equals(shown)) return;
        shown = state;
        Intent open = new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        Notification.Builder n = new Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat)
            .setColor(getColor(R.color.brand))
            .setContentIntent(PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE))
            .setOnlyAlertOnce(true)
            .setOngoing(true);
        if (track != null) {
            String title = track.optString("title");
            String artist = track.optString("artist");
            session.setMetadata(new MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, title)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, artist)
                .build());
            session.setPlaybackState(new PlaybackState.Builder()
                .setActions(PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE | PlaybackState.ACTION_PLAY_PAUSE
                    | PlaybackState.ACTION_SKIP_TO_NEXT | PlaybackState.ACTION_SKIP_TO_PREVIOUS)
                .setState(playing ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED, PlaybackState.PLAYBACK_POSITION_UNKNOWN, 1)
                .build());
            n.setContentTitle(title)
                .setContentText(artist)
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .addAction(button("prev", "Previous", android.R.drawable.ic_media_previous))
                .addAction(playing ? button("toggle", "Pause", android.R.drawable.ic_media_pause) : button("toggle", "Play", android.R.drawable.ic_media_play))
                .addAction(button("next", "Next", android.R.drawable.ic_media_next))
                .setStyle(new Notification.MediaStyle().setMediaSession(session.getSessionToken()).setShowActionsInCompactView(0, 1, 2));
        } else {
            n.setContentTitle(transfers ? "Transferring files" : "SharD").setContentText(transfers ? "Open SharD to see the progress" : "Waiting for your Discord sign-in");
        }
        session.setActive(track != null);
        if (Build.VERSION.SDK_INT >= 29) {
            int type = track == null ? ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
                : transfers ? ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK | ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
                : ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK;
            startForeground(NOTIFICATION, n.build(), type);
        } else {
            startForeground(NOTIFICATION, n.build());
        }
    }

    private Notification.Action button(String command, String label, int icon) {
        Intent i = new Intent(this, BackgroundService.class).setAction(command);
        PendingIntent press = PendingIntent.getService(this, 0, i, PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Action.Builder(Icon.createWithResource(this, icon), label, press).build();
    }

    /** Android 15 allows six hours a day of transfers in the background; they go on when SharD is opened. */
    @Override
    public void onTimeout(int id, int type) {
        stopSelf();
    }

    @Override
    public void onDestroy() {
        running = false;
        handler.removeCallbacks(check);
        session.release();
        awake.release();
    }
}
