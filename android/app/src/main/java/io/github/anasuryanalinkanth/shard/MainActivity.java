package io.github.anasuryanalinkanth.shard;

import android.Manifest;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.graphics.Color;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.system.ErrnoException;
import android.system.Os;
import android.view.Gravity;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.JavascriptInterface;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.TextView;
import java.io.File;
import java.io.IOException;
import java.util.ArrayDeque;
import java.util.Queue;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import org.json.JSONObject;

/**
 * SharD's window: a web view showing the same interface as on the desktop,
 * from the Rust core's server inside this app. What the page can't do by
 * itself (saving to Downloads, opening other apps) goes through {@link Bridge},
 * which frontend/src/android.ts uses.
 */
public final class MainActivity extends Activity {
    private static final int PICK_FILES = 1;
    private static final int ASK_STORAGE = 2;
    private static final int ASK_NOTIFICATIONS = 3;
    /** a sign-in on discord.com is given up after this long (oauth.rs, PENDING_TTL) */
    private static final long SIGN_IN_MS = 10 * 60_000;

    /** the window, while there is one: the music controls in the notification reach the page through it */
    static MainActivity current;

    private FrameLayout root;
    private WebView web;
    private String home;
    private View fullscreen;
    private WebChromeClient.CustomViewCallback fullscreenDone;
    private ValueCallback<Uri[]> picking;
    private final Queue<Runnable> waitingForStorage = new ArrayDeque<>();
    private int barColor;

    static File dataDir(Context context) {
        return new File(context.getFilesDir(), "SharD");
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        current = this;
        root = new FrameLayout(this);
        setContentView(root);
        barColor = getColor(R.color.background);
        root.setOnApplyWindowInsetsListener(this::fitBars);
        if (Build.VERSION.SDK_INT >= 30) getWindow().setDecorFitsSystemWindows(false);
        paintBars();
        String standIn = debuggable() ? getIntent().getStringExtra("discord") : null;
        new Thread(() -> {
            try {
                Os.setenv("HOSTNAME", Build.MODEL, true); // how this phone is called on the person's other devices
                if (standIn != null) Os.setenv("SHARD_DISCORD_API", standIn, true); // installer/try/android.mjs
            } catch (ErrnoException e) {
                // SharD says "phone" instead
            }
            String url = Native.start(dataDir(this).getPath());
            runOnUiThread(() -> {
                home = url;
                if (!isDestroyed()) show();
            });
        }, "shard-start").start();
    }

    private boolean debuggable() {
        return (getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0;
    }

    /** The page needs a web view from 2023 or later; Android updates it on its own through the Play Store. */
    private static final int OLDEST_WEB_VIEW = 111;

    private boolean oldWebView() {
        PackageInfo p = WebView.getCurrentWebViewPackage();
        if (p == null || p.versionName == null) return false;
        Matcher major = Pattern.compile("^(\\d+)\\.").matcher(p.versionName);
        return major.find() && Integer.parseInt(major.group(1)) < OLDEST_WEB_VIEW;
    }

    private void show() {
        if (oldWebView()) {
            TextView note = new TextView(this);
            note.setText("SharD needs a newer Android System WebView. Update it in the Play Store, then open SharD again.");
            note.setTextSize(18);
            note.setGravity(Gravity.CENTER);
            root.addView(note, new FrameLayout.LayoutParams(-1, -1));
            return;
        }
        web = new WebView(this);
        web.setBackgroundColor(barColor);
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true); // only SharD's own page is ever shown
        s.setDomStorageEnabled(true);
        s.setMediaPlaybackRequiresUserGesture(false); // the next song starts by itself
        s.setAllowFileAccess(false);
        s.setAllowContentAccess(false);
        // music goes on with the screen off
        web.setRendererPriorityPolicy(WebView.RENDERER_PRIORITY_IMPORTANT, false);
        if (debuggable()) WebView.setWebContentsDebuggingEnabled(true);
        web.setWebViewClient(new Page());
        web.setWebChromeClient(new Chrome());
        web.addJavascriptInterface(new Bridge(), "SharDAndroid");
        root.addView(web, 0, new FrameLayout.LayoutParams(-1, -1));
        web.loadUrl(home);
    }

    /** Tell the page's music player: "toggle", "next" or "prev". */
    void media(String command) {
        if (web != null) web.evaluateJavascript("window.__shardMedia && window.__shardMedia('" + command + "')", null);
    }

    @Override
    public void onBackPressed() {
        if (fullscreen != null) {
            fullscreenDone.onCustomViewHidden();
        } else if (web == null) {
            super.onBackPressed();
        } else {
            web.evaluateJavascript("!!(window.__shardBack && window.__shardBack())", handled -> {
                if (!"true".equals(handled)) moveTaskToBack(true);
            });
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        BackgroundService.signingInUntil = 0;
    }

    @Override
    protected void onPause() {
        super.onPause();
        BackgroundService.startIfNeeded(this); // while still allowed to
    }

    @Override
    protected void onDestroy() {
        if (current == this) {
            current = null;
            // the page is gone, and with it the music and uploads it was sending
            BackgroundService.playing = false;
            BackgroundService.working = false;
        }
        if (picking != null) picking.onReceiveValue(null);
        if (web != null) {
            root.removeView(web);
            web.destroy();
        }
        super.onDestroy();
    }

    // --- the screen's edges ---

    private WindowInsets fitBars(View v, WindowInsets insets) {
        if (fullscreen != null) {
            v.setPadding(0, 0, 0, 0);
        } else if (Build.VERSION.SDK_INT >= 30) {
            Insets i = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
            v.setPadding(i.left, i.top, i.right, i.bottom);
            return WindowInsets.CONSUMED;
        }
        return insets; // before Android 11 the system keeps the page clear of the bars
    }

    @SuppressWarnings("deprecation") // from Android 15 on the bars are clear and only the page's edge shows
    private void paintBars() {
        root.setBackgroundColor(barColor);
        getWindow().setStatusBarColor(barColor);
        getWindow().setNavigationBarColor(barColor);
        boolean light = Color.luminance(barColor) > 0.4;
        if (Build.VERSION.SDK_INT >= 30) {
            int darkIcons = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
            root.post(() -> {
                WindowInsetsController c = getWindow().getInsetsController();
                if (c != null) c.setSystemBarsAppearance(light ? darkIcons : 0, darkIcons);
            });
        } else {
            getWindow().getDecorView().setSystemUiVisibility(light ? View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR : 0);
        }
    }

    @SuppressWarnings("deprecation")
    private void hideBars(boolean hide) {
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsController c = getWindow().getInsetsController();
            if (c == null) return;
            c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            if (hide) c.hide(WindowInsets.Type.systemBars());
            else c.show(WindowInsets.Type.systemBars());
        } else if (hide) {
            getWindow().getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_FULLSCREEN | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
        } else {
            paintBars();
        }
        root.requestApplyInsets();
    }

    // --- links, files, permissions ---

    private static boolean allowed(Uri u) {
        String host = u.getHost();
        if (!"https".equals(u.getScheme()) || host == null) return false;
        return host.equals("discord.com") || host.equals("www.discord.com")
            || (host.equals("github.com") && String.valueOf(u.getPath()).startsWith("/AnasuryaNalinkanth/SharD/"));
    }

    /** Open in the browser, not in an app that claims the address: the sign-in has to come back to SharD's server. */
    private boolean browse(Uri u) {
        Intent view = new Intent(Intent.ACTION_VIEW, u).addCategory(Intent.CATEGORY_BROWSABLE).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        Intent any = new Intent(Intent.ACTION_VIEW, Uri.parse("https://example.com")).addCategory(Intent.CATEGORY_BROWSABLE);
        ResolveInfo browser = getPackageManager().resolveActivity(any, PackageManager.MATCH_DEFAULT_ONLY);
        // with no default browser this is Android's own chooser, which can't be named
        if (browser != null && !"android".equals(browser.activityInfo.packageName)) view.setPackage(browser.activityInfo.packageName);
        try {
            startActivity(view);
            return true;
        } catch (ActivityNotFoundException e) {
            try {
                startActivity(view.setPackage(null));
                return true;
            } catch (ActivityNotFoundException none) {
                return false;
            }
        }
    }

    /** A free name in Downloads/SharD, or "" when Android won't let SharD write there. */
    private static String freePath(String name) {
        File dir = new File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "SharD");
        dir.mkdirs();
        int dot = name.lastIndexOf('.');
        String stem = dot > 0 ? name.substring(0, dot) : name;
        String extension = dot > 0 ? name.substring(dot) : "";
        for (int i = 0; i < 1000; i++) {
            File file = new File(dir, i == 0 ? name : stem + " (" + i + ")" + extension);
            try {
                // creating it also finds files of an earlier install, which are there but can't be seen
                if (file.createNewFile()) {
                    file.delete();
                    return file.getPath();
                }
            } catch (IOException e) {
                if (!dir.canWrite()) return "";
            }
        }
        return "";
    }

    private void answer(int call, String value) {
        runOnUiThread(() -> {
            if (web != null) web.evaluateJavascript("window.__shardAndroid(" + call + "," + JSONObject.quote(value) + ")", null);
        });
    }

    private void askNotifications() {
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, ASK_NOTIFICATIONS); // Android stops asking after two refusals
        }
    }

    @Override
    public void onRequestPermissionsResult(int request, String[] names, int[] results) {
        if (request != ASK_STORAGE) return;
        for (Runnable r; (r = waitingForStorage.poll()) != null; ) r.run();
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request != PICK_FILES || picking == null) return;
        Uri[] files = null;
        if (result == RESULT_OK && data != null) {
            if (data.getClipData() != null) {
                files = new Uri[data.getClipData().getItemCount()];
                for (int i = 0; i < files.length; i++) files[i] = data.getClipData().getItemAt(i).getUri();
            } else if (data.getData() != null) {
                files = new Uri[] {data.getData()};
            }
        }
        picking.onReceiveValue(files);
        picking = null;
    }

    /** What the page can ask for. Called on a thread of the web view's. */
    private final class Bridge {
        @JavascriptInterface
        public void savePath(int call, String name) {
            String file = new File(name).getName();
            Runnable find = () -> new Thread(() -> answer(call, freePath(file))).start();
            if (Build.VERSION.SDK_INT >= 30 || checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED) {
                find.run();
                return;
            }
            runOnUiThread(() -> {
                waitingForStorage.add(find);
                requestPermissions(new String[] {Manifest.permission.WRITE_EXTERNAL_STORAGE}, ASK_STORAGE);
            });
        }

        @JavascriptInterface
        public boolean openFile(String path) {
            Uri uri = OpenProvider.uriFor(MainActivity.this, path);
            if (uri == null) return false;
            try {
                startActivity(new Intent(Intent.ACTION_VIEW).setDataAndType(uri, OpenProvider.typeOf(path)).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION));
                return true;
            } catch (ActivityNotFoundException e) {
                return false;
            }
        }

        /** Android's list of apps to send a file to. */
        @JavascriptInterface
        public boolean shareFile(String path) {
            Uri uri = OpenProvider.uriFor(MainActivity.this, path);
            if (uri == null) return false;
            Intent send = new Intent(Intent.ACTION_SEND).setType(OpenProvider.typeOf(path)).putExtra(Intent.EXTRA_STREAM, uri).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            send.setClipData(ClipData.newRawUri(null, uri)); // the permission reaches the chosen app through this
            startActivity(Intent.createChooser(send, null));
            return true;
        }

        @JavascriptInterface
        public boolean openLink(String url) {
            Uri u = Uri.parse(url);
            if (!allowed(u)) return false;
            // Android may freeze an app nobody sees, and Discord's answer comes to this one
            if (String.valueOf(u.getPath()).startsWith("/oauth2/")) BackgroundService.signingInUntil = System.currentTimeMillis() + SIGN_IN_MS;
            return browse(u);
        }

        @JavascriptInterface
        public void playing(boolean on) {
            BackgroundService.playing = on;
            runOnUiThread(() -> {
                if (on) askNotifications();
                BackgroundService.startIfNeeded(MainActivity.this);
            });
        }

        @JavascriptInterface
        public void working(boolean on) {
            BackgroundService.working = on;
            if (on) runOnUiThread(MainActivity.this::askNotifications);
        }

        @JavascriptInterface
        public void barColor(String rgb) {
            Matcher m = Pattern.compile("rgba?\\((\\d+), (\\d+), (\\d+).*").matcher(rgb);
            if (!m.matches()) return;
            int color = Color.rgb(Integer.parseInt(m.group(1)), Integer.parseInt(m.group(2)), Integer.parseInt(m.group(3)));
            runOnUiThread(() -> {
                barColor = color;
                paintBars();
            });
        }
    }

    private final class Page extends WebViewClient {
        /** SharD's page stays; anything else is a link for the browser. */
        @Override
        public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
            Uri u = request.getUrl();
            Uri own = Uri.parse(home);
            if ("http".equals(u.getScheme()) && String.valueOf(own.getAuthority()).equals(u.getAuthority())) return false;
            if (allowed(u)) browse(u);
            return true;
        }

        /** Android took the page's memory back: open it again. */
        @Override
        public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
            BackgroundService.playing = false;
            BackgroundService.working = false;
            if (fullscreen != null) fullscreenDone.onCustomViewHidden();
            root.removeView(view);
            view.destroy();
            show();
            return true;
        }
    }

    private final class Chrome extends WebChromeClient {
        @Override
        public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> done, FileChooserParams params) {
            if (picking != null) picking.onReceiveValue(null);
            picking = done;
            Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType("*/*")
                .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, params.getMode() == FileChooserParams.MODE_OPEN_MULTIPLE);
            try {
                startActivityForResult(pick, PICK_FILES);
            } catch (ActivityNotFoundException e) {
                picking = null;
                return false;
            }
            return true;
        }

        /** The video player's full screen button. */
        @Override
        public void onShowCustomView(View view, CustomViewCallback done) {
            if (fullscreen != null) {
                done.onCustomViewHidden();
                return;
            }
            fullscreen = view;
            fullscreenDone = done;
            view.setBackgroundColor(Color.BLACK);
            root.addView(view, new FrameLayout.LayoutParams(-1, -1));
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            hideBars(true);
        }

        @Override
        public void onHideCustomView() {
            if (fullscreen == null) return;
            root.removeView(fullscreen);
            fullscreen = null;
            fullscreenDone = null;
            getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            hideBars(false);
        }
    }
}
