package io.github.anasuryanalinkanth.shard;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import android.webkit.MimeTypeMap;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;

/**
 * Lets the app a file is opened in read that one file. Only verified copies
 * SharD made for opening (its "open" folder) can be reached, read only, and
 * only by an app SharD handed the address to.
 */
public final class OpenProvider extends ContentProvider {
    private static final String AUTHORITY = "io.github.anasuryanalinkanth.shard.open";

    /** The address of {@code path}, or null when it isn't in the open folder. */
    static Uri uriFor(Context context, String path) {
        try {
            String root = root(context).getPath() + "/";
            String file = new File(path).getCanonicalPath();
            if (!file.startsWith(root)) return null;
            return new Uri.Builder().scheme("content").authority(AUTHORITY).path(file.substring(root.length())).build();
        } catch (IOException e) {
            return null;
        }
    }

    static String typeOf(String name) {
        int dot = name.lastIndexOf('.');
        String type = dot < 0 ? null : MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substring(dot + 1).toLowerCase());
        return type == null ? "application/octet-stream" : type;
    }

    private static File root(Context context) throws IOException {
        return new File(MainActivity.dataDir(context), "open").getCanonicalFile();
    }

    private File file(Uri uri) throws FileNotFoundException {
        try {
            File root = root(getContext());
            File file = new File(root, String.valueOf(uri.getPath())).getCanonicalFile();
            if (file.getPath().startsWith(root.getPath() + "/") && file.isFile()) return file;
        } catch (IOException e) {
            // answered below
        }
        throw new FileNotFoundException();
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!"r".equals(mode)) throw new FileNotFoundException("read only");
        return ParcelFileDescriptor.open(file(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public Cursor query(Uri uri, String[] columns, String where, String[] args, String order) {
        MatrixCursor rows = new MatrixCursor(new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE});
        try {
            File file = file(uri);
            // the copy is called "<8 characters of its id> <name>"
            rows.addRow(new Object[] {file.getName().replaceFirst("^[0-9a-f]{8} ", ""), file.length()});
        } catch (FileNotFoundException e) {
            // no such file: no rows
        }
        return rows;
    }

    @Override
    public String getType(Uri uri) {
        return typeOf(String.valueOf(uri.getLastPathSegment()));
    }

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int update(Uri uri, ContentValues values, String where, String[] args) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int delete(Uri uri, String where, String[] args) {
        throw new UnsupportedOperationException();
    }
}
