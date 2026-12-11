package ai.storyteller.effectcraft;

import android.app.Activity;
import android.app.NativeActivity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.database.Cursor;
import android.graphics.Insets;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.FileObserver;
import android.os.Process;
import android.provider.OpenableColumns;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.DisplayCutout;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

public class EffectCraftActivity extends NativeActivity {
    static {
        System.loadLibrary("effectcraft_android");
    }

    private static final int SAF_MODE_OPEN = 0;
    private static final int SAF_MODE_SAVE = 1;
    private static final int SAF_MODE_FOLDER = 2;
    private static final String IME_SENTINEL = "\u200B\u200B";
    private static final String PREFS_SAF_SAVES = "saf_save_targets";

    private static native void nativeRegisterActivity(EffectCraftActivity activity);
    private static native void nativeOnSafeAreaInsets(float left, float top, float right, float bottom);
    private static native void nativeOnSafResult(int requestId, String[] paths, String error);
    private static native void nativeOnImeCommitText(String text);
    private static native void nativeOnKeyEvent(int keyCode, boolean pressed, int metaState);
    private static native void nativeOnPointerBatch(int action, int pointerId, int toolType, int buttons, float[] samples);
    private static native void nativeAudioFill(float[] buffer, long playbackHeadFrames);

    private final Map<Integer, Integer> pendingModes = new HashMap<>();
    private final ConcurrentHashMap<String, Uri> safSaveTargets = new ConcurrentHashMap<>();
    private final ConcurrentHashMap<String, Long> safSaveStamps = new ConcurrentHashMap<>();
    private final ExecutorService ioExecutor = Executors.newSingleThreadExecutor();
    private final ScheduledExecutorService syncScheduler = Executors.newSingleThreadScheduledExecutor();

    private EditText imeBridge;
    private boolean resettingImeText = false;
    private boolean imeVisible = false;

    @SuppressWarnings("deprecation")
    private FileObserver safSaveObserver;

    private final Object audioLock = new Object();
    private volatile boolean audioRunning = false;
    private Thread audioThread;
    private AudioTrack audioTrack;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        getWindow().takeInputQueue(null);
        nativeRegisterActivity(this);
        installImeBridge();
        applyTabletImmersiveMode();
        initSafSaveSync();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            applyTabletImmersiveMode();
        }
    }

    @Override
    protected void onPause() {
        stopAudioOut();
        flushSafSavesAsync();
        super.onPause();
    }

    @Override
    protected void onStop() {
        flushSafSavesAsync();
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        stopAudioOut();
        if (safSaveObserver != null) {
            safSaveObserver.stopWatching();
            safSaveObserver = null;
        }
        syncScheduler.shutdownNow();
        ioExecutor.shutdown();
        super.onDestroy();
    }

    private void applyTabletImmersiveMode() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            getWindow().setDecorFitsSystemWindows(false);
            WindowInsetsController controller = getWindow().getInsetsController();
            if (controller != null) {
                controller.hide(WindowInsets.Type.statusBars() | WindowInsets.Type.navigationBars());
                controller.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            }
        } else {
            View decor = getWindow().getDecorView();
            decor.setSystemUiVisibility(
                    View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                            | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
            );
        }
        View decor = getWindow().getDecorView();
        decor.setOnApplyWindowInsetsListener((view, insets) -> {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                Insets bars = insets.getInsets(WindowInsets.Type.displayCutout());
                nativeOnSafeAreaInsets(bars.left, bars.top, bars.right, bars.bottom);
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P && insets.getDisplayCutout() != null) {
                DisplayCutout dc = insets.getDisplayCutout();
                nativeOnSafeAreaInsets(dc.getSafeInsetLeft(), dc.getSafeInsetTop(), dc.getSafeInsetRight(), dc.getSafeInsetBottom());
            } else {
                nativeOnSafeAreaInsets(0.0f, 0.0f, 0.0f, 0.0f);
            }
            return view.onApplyWindowInsets(insets);
        });
        decor.requestApplyInsets();
    }

    private void installImeBridge() {
        imeBridge = new EditText(this);
        imeBridge.setAlpha(0.01f);
        imeBridge.setBackground(null);
        imeBridge.setFocusable(false);
        imeBridge.setFocusableInTouchMode(false);
        imeBridge.setVisibility(View.GONE);
        imeBridge.setInputType(
                InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                        | InputType.TYPE_TEXT_FLAG_MULTI_LINE
        );
        imeBridge.setImeOptions(EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_FLAG_NO_FULLSCREEN);
        imeBridge.addTextChangedListener(new TextWatcher() {
            @Override
            public void beforeTextChanged(CharSequence s, int start, int count, int after) {}

            @Override
            public void onTextChanged(CharSequence s, int start, int before, int count) {}

            @Override
            public void afterTextChanged(Editable s) {
                if (resettingImeText || BaseInputConnection.getComposingSpanStart(s) != -1) {
                    return;
                }
                String current = s.toString();
                if (!current.startsWith(IME_SENTINEL)) {
                    int kept = current.startsWith("\u200B") ? 1 : 0;
                    int deleted = IME_SENTINEL.length() - kept;
                    for (int i = 0; i < deleted; i++) {
                        nativeOnKeyEvent(KeyEvent.KEYCODE_DEL, true, 0);
                        nativeOnKeyEvent(KeyEvent.KEYCODE_DEL, false, 0);
                    }
                    String rest = current.substring(kept).replace("\u200B", "");
                    resetImeSentinel(s);
                    if (!rest.isEmpty()) {
                        commitTextWithNewlines(rest);
                    }
                } else if (current.length() > IME_SENTINEL.length()) {
                    String added = current.substring(IME_SENTINEL.length()).replace("\u200B", "");
                    resetImeSentinel(s);
                    if (!added.isEmpty()) {
                        commitTextWithNewlines(added);
                    }
                }
            }
        });
        addContentView(imeBridge, new ViewGroup.LayoutParams(2, 2));
    }

    private void resetImeSentinel(Editable s) {
        resettingImeText = true;
        s.replace(0, s.length(), IME_SENTINEL);
        if (imeBridge != null) {
            imeBridge.setSelection(IME_SENTINEL.length());
        }
        resettingImeText = false;
    }

    private void commitTextWithNewlines(String text) {
        int start = 0;
        for (int i = 0; i < text.length(); i++) {
            if (text.charAt(i) == '\n') {
                if (i > start) {
                    nativeOnImeCommitText(text.substring(start, i));
                }
                nativeOnKeyEvent(KeyEvent.KEYCODE_ENTER, true, 0);
                nativeOnKeyEvent(KeyEvent.KEYCODE_ENTER, false, 0);
                start = i + 1;
            }
        }
        if (start < text.length()) {
            nativeOnImeCommitText(text.substring(start));
        }
    }

    @Override
    public boolean dispatchTouchEvent(MotionEvent event) {
        forwardMotionEvent(event);
        return true;
    }

    @Override
    public boolean dispatchGenericMotionEvent(MotionEvent event) {
        forwardMotionEvent(event);
        return true;
    }

    private void forwardMotionEvent(MotionEvent event) {
        int action = event.getActionMasked();
        int buttons = event.getButtonState();
        int historySize = event.getHistorySize();

        if (action == MotionEvent.ACTION_DOWN
                || action == MotionEvent.ACTION_UP
                || action == MotionEvent.ACTION_POINTER_DOWN
                || action == MotionEvent.ACTION_POINTER_UP) {
            sendPointerSamples(action, event, event.getActionIndex(), buttons, 0);
            return;
        }

        int count = event.getPointerCount();
        for (int idx = 0; idx < count; idx++) {
            sendPointerSamples(action, event, idx, buttons, historySize);
        }
    }

    private void sendPointerSamples(int action, MotionEvent event, int idx, int buttons, int historySize) {
        int total = historySize + 1;
        float[] packed = new float[total * 5];
        int offset = 0;
        for (int h = 0; h < historySize; h++) {
            packed[offset++] = event.getHistoricalX(idx, h);
            packed[offset++] = event.getHistoricalY(idx, h);
            packed[offset++] = event.getHistoricalPressure(idx, h);
            packed[offset++] = event.getHistoricalAxisValue(MotionEvent.AXIS_TILT, idx, h);
            packed[offset++] = event.getHistoricalAxisValue(MotionEvent.AXIS_ORIENTATION, idx, h);
        }
        packed[offset++] = event.getX(idx);
        packed[offset++] = event.getY(idx);
        packed[offset++] = event.getPressure(idx);
        packed[offset++] = event.getAxisValue(MotionEvent.AXIS_TILT, idx);
        packed[offset] = event.getAxisValue(MotionEvent.AXIS_ORIENTATION, idx);

        nativeOnPointerBatch(action, event.getPointerId(idx), event.getToolType(idx), buttons, packed);
    }

    public String getAppFilesDir() {
        File dir = getFilesDir();
        return dir != null ? dir.getAbsolutePath() : null;
    }

    public void setSoftKeyboardVisible(final boolean visible) {
        runOnUiThread(() -> {
            imeVisible = visible;
            if (imeBridge == null) {
                return;
            }
            InputMethodManager imm = (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
            if (imm == null) {
                return;
            }
            if (visible) {
                resettingImeText = true;
                imeBridge.setText(IME_SENTINEL);
                imeBridge.setSelection(IME_SENTINEL.length());
                resettingImeText = false;
                imeBridge.setVisibility(View.VISIBLE);
                imeBridge.setFocusable(true);
                imeBridge.setFocusableInTouchMode(true);
                imeBridge.requestFocus();
                imeBridge.post(() -> imm.showSoftInput(imeBridge, InputMethodManager.SHOW_IMPLICIT));
            } else {
                imm.hideSoftInputFromWindow(imeBridge.getWindowToken(), 0);
                imeBridge.clearFocus();
                imeBridge.setFocusable(false);
                imeBridge.setFocusableInTouchMode(false);
                imeBridge.setVisibility(View.GONE);
            }
        });
    }

    public String getClipboardText() {
        final String[] holder = new String[1];
        final Object latch = new Object();
        synchronized (latch) {
            runOnUiThread(() -> {
                try {
                    ClipboardManager cm = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
                    if (cm != null && cm.hasPrimaryClip()) {
                        ClipData clip = cm.getPrimaryClip();
                        if (clip != null && clip.getItemCount() > 0) {
                            CharSequence cs = clip.getItemAt(0).coerceToText(this);
                            if (cs != null) {
                                holder[0] = cs.toString();
                            }
                        }
                    }
                } catch (Throwable ignored) {
                }
                synchronized (latch) {
                    latch.notifyAll();
                }
            });
            try {
                latch.wait(500);
            } catch (InterruptedException ignored) {
            }
        }
        return holder[0];
    }

    @SuppressWarnings("deprecation")
    private void initSafSaveSync() {
        SharedPreferences prefs = getSharedPreferences(PREFS_SAF_SAVES, MODE_PRIVATE);
        for (Map.Entry<String, ?> entry : prefs.getAll().entrySet()) {
            if (entry.getValue() instanceof String) {
                try {
                    safSaveTargets.put(entry.getKey(), Uri.parse((String) entry.getValue()));
                } catch (Throwable ignored) {
                }
            }
        }
        File dir = safSaveDir();
        safSaveObserver = new FileObserver(dir.getAbsolutePath(), FileObserver.CLOSE_WRITE | FileObserver.MOVED_TO) {
            @Override
            public void onEvent(int event, String path) {
                if (path != null) {
                    String full = new File(dir, path).getAbsolutePath();
                    ioExecutor.execute(() -> syncOneSafTarget(full));
                }
            }
        };
        safSaveObserver.startWatching();
        syncScheduler.scheduleWithFixedDelay(this::syncAllSafTargets, 700, 700, TimeUnit.MILLISECONDS);
    }

    private void flushSafSavesAsync() {
        if (!ioExecutor.isShutdown()) {
            ioExecutor.execute(this::syncAllSafTargets);
        }
    }

    private void syncAllSafTargets() {
        for (String localPath : safSaveTargets.keySet()) {
            syncOneSafTarget(localPath);
        }
    }

    private void syncOneSafTarget(String localPath) {
        Uri uri = safSaveTargets.get(localPath);
        if (uri == null) {
            return;
        }
        File file = new File(localPath);
        if (!file.exists() || file.length() <= 0) {
            return;
        }
        long stamp = (file.lastModified() << 20) ^ file.length();
        Long prev = safSaveStamps.get(localPath);
        if (prev != null && prev == stamp) {
            return;
        }
        try (InputStream in = new FileInputStream(file);
             OutputStream out = getContentResolver().openOutputStream(uri, "wt")) {
            if (out == null) {
                return;
            }
            byte[] buf = new byte[65536];
            int n;
            while ((n = in.read(buf)) > 0) {
                out.write(buf, 0, n);
            }
            out.flush();
            safSaveStamps.put(localPath, stamp);
        } catch (Throwable ignored) {
        }
    }

    public void openSafDialog(final int requestId, final int mode, final String suggestedName, final boolean allowMultiple) {
        runOnUiThread(() -> {
            try {
                Intent intent;
                if (mode == SAF_MODE_SAVE) {
                    intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
                    intent.addCategory(Intent.CATEGORY_OPENABLE);
                    intent.setType("*/*");
                    if (suggestedName != null && !suggestedName.isEmpty()) {
                        intent.putExtra(Intent.EXTRA_TITLE, suggestedName);
                    }
                } else if (mode == SAF_MODE_FOLDER) {
                    intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
                } else {
                    intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                    intent.addCategory(Intent.CATEGORY_OPENABLE);
                    intent.setType("*/*");
                    if (allowMultiple) {
                        intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
                    }
                }
                synchronized (pendingModes) {
                    pendingModes.put(requestId, mode);
                }
                startActivityForResult(intent, requestId);
            } catch (Throwable t) {
                nativeOnSafResult(requestId, null, t.getMessage() != null ? t.getMessage() : "Failed to launch SAF");
            }
        });
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        Integer mode;
        synchronized (pendingModes) {
            mode = pendingModes.remove(requestCode);
        }
        if (mode == null) {
            super.onActivityResult(requestCode, resultCode, data);
            return;
        }
        if (resultCode != Activity.RESULT_OK || data == null) {
            nativeOnSafResult(requestCode, new String[0], null);
            return;
        }
        try {
            if (mode == SAF_MODE_FOLDER) {
                Uri treeUri = data.getData();
                if (treeUri != null) {
                    takePersistablePermissions(treeUri, Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
                }
                File dir = new File(getFilesDir(), "exports");
                dir.mkdirs();
                nativeOnSafResult(requestCode, new String[]{dir.getAbsolutePath()}, null);
                return;
            }
            if (mode == SAF_MODE_SAVE) {
                Uri uri = data.getData();
                if (uri == null) {
                    nativeOnSafResult(requestCode, new String[0], null);
                    return;
                }
                takePersistablePermissions(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
                String name = queryDisplayName(uri, "Untitled.ecproj");
                File outFile = new File(safSaveDir(), requestCode + "_" + sanitizeName(name));
                String localPath = outFile.getAbsolutePath();
                safSaveTargets.put(localPath, uri);
                getSharedPreferences(PREFS_SAF_SAVES, MODE_PRIVATE).edit().putString(localPath, uri.toString()).apply();
                nativeOnSafResult(requestCode, new String[]{localPath}, null);
                return;
            }
            List<Uri> uris = extractUris(data);
            if (uris.isEmpty()) {
                nativeOnSafResult(requestCode, new String[0], null);
                return;
            }
            ioExecutor.execute(() -> {
                List<String> paths = new ArrayList<>();
                for (Uri uri : uris) {
                    takePersistablePermissions(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
                    try {
                        paths.add(copyUriToImports(requestCode, uri));
                    } catch (Throwable ignored) {
                    }
                }
                if (paths.isEmpty()) {
                    nativeOnSafResult(requestCode, null, "Could not import selected file(s)");
                } else {
                    nativeOnSafResult(requestCode, paths.toArray(new String[0]), null);
                }
            });
        } catch (Throwable t) {
            nativeOnSafResult(requestCode, null, t.getMessage() != null ? t.getMessage() : "SAF import failed");
        }
    }

    private void takePersistablePermissions(Uri uri, int flags) {
        try {
            getContentResolver().takePersistableUriPermission(uri, flags);
        } catch (Throwable ignored) {
        }
    }

    private List<Uri> extractUris(Intent data) {
        List<Uri> uris = new ArrayList<>();
        ClipData clip = data.getClipData();
        if (clip != null) {
            for (int i = 0; i < clip.getItemCount(); i++) {
                Uri uri = clip.getItemAt(i).getUri();
                if (uri != null) {
                    uris.add(uri);
                }
            }
        } else if (data.getData() != null) {
            uris.add(data.getData());
        }
        return uris;
    }

    private File safSaveDir() {
        File dir = new File(getFilesDir(), "saf_saves");
        if (!dir.exists()) {
            dir.mkdirs();
        }
        return dir;
    }

    private File safImportsDir() {
        File dir = new File(getFilesDir(), "saf_imports");
        if (!dir.exists()) {
            dir.mkdirs();
        }
        return dir;
    }

    private String queryDisplayName(Uri uri, String fallback) {
        try (Cursor c = getContentResolver().query(uri, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (idx >= 0) {
                    String name = c.getString(idx);
                    if (name != null && !name.isEmpty()) {
                        return name;
                    }
                }
            }
        } catch (Throwable ignored) {
        }
        return fallback;
    }

    private String copyUriToImports(int requestId, Uri uri) throws Exception {
        String name = sanitizeName(queryDisplayName(uri, "imported_" + System.currentTimeMillis()));
        File dst = new File(safImportsDir(), requestId + "_" + name);
        try (InputStream in = getContentResolver().openInputStream(uri);
             FileOutputStream out = new FileOutputStream(dst)) {
            if (in == null) {
                throw new IllegalStateException("Could not open input stream for URI");
            }
            byte[] buf = new byte[65536];
            int n;
            while ((n = in.read(buf)) > 0) {
                out.write(buf, 0, n);
            }
            out.flush();
        }
        return dst.getAbsolutePath();
    }

    private static String sanitizeName(String name) {
        return name.replace('/', '_').replace('\\', '_');
    }

    public boolean startAudioOut(int sampleRate) {
        synchronized (audioLock) {
            stopAudioOut();
            try {
                int minBuf = AudioTrack.getMinBufferSize(
                        sampleRate,
                        AudioFormat.CHANNEL_OUT_STEREO,
                        AudioFormat.ENCODING_PCM_FLOAT
                );
                int bufBytes = Math.max(minBuf, 4096 * 4);
                AudioTrack track = new AudioTrack.Builder()
                        .setAudioAttributes(new AudioAttributes.Builder()
                                .setUsage(AudioAttributes.USAGE_MEDIA)
                                .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                                .build())
                        .setAudioFormat(new AudioFormat.Builder()
                                .setEncoding(AudioFormat.ENCODING_PCM_FLOAT)
                                .setSampleRate(sampleRate)
                                .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                                .build())
                        .setBufferSizeInBytes(bufBytes)
                        .setTransferMode(AudioTrack.MODE_STREAM)
                        .build();
                audioTrack = track;
                audioRunning = true;
                track.play();
                audioThread = new Thread(() -> {
                    Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO);
                    float[] buf = new float[2048];
                    while (audioRunning) {
                        long head = track.getPlaybackHeadPosition() & 0xFFFFFFFFL;
                        nativeAudioFill(buf, head);
                        if (!audioRunning) {
                            break;
                        }
                        track.write(buf, 0, buf.length, AudioTrack.WRITE_BLOCKING);
                    }
                }, "EffectCraftAudio");
                audioThread.start();
                return true;
            } catch (Throwable t) {
                return false;
            }
        }
    }

    public void stopAudioOut() {
        synchronized (audioLock) {
            audioRunning = false;
            if (audioTrack != null) {
                try {
                    audioTrack.pause();
                } catch (Throwable ignored) {
                }
                try {
                    audioTrack.flush();
                } catch (Throwable ignored) {
                }
            }
            if (audioThread != null) {
                try {
                    audioThread.join(250);
                } catch (InterruptedException ignored) {
                }
                audioThread = null;
            }
            if (audioTrack != null) {
                try {
                    audioTrack.stop();
                } catch (Throwable ignored) {
                }
                try {
                    audioTrack.release();
                } catch (Throwable ignored) {
                }
                audioTrack = null;
            }
        }
    }

    private static boolean isNavigationOrEditKey(int keyCode) {
        return keyCode == KeyEvent.KEYCODE_ENTER
                || keyCode == KeyEvent.KEYCODE_DEL
                || keyCode == KeyEvent.KEYCODE_FORWARD_DEL
                || keyCode == KeyEvent.KEYCODE_TAB
                || keyCode == KeyEvent.KEYCODE_ESCAPE
                || keyCode == KeyEvent.KEYCODE_DPAD_LEFT
                || keyCode == KeyEvent.KEYCODE_DPAD_RIGHT
                || keyCode == KeyEvent.KEYCODE_DPAD_UP
                || keyCode == KeyEvent.KEYCODE_DPAD_DOWN;
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        if (event != null) {
            int action = event.getAction();
            int keyCode = event.getKeyCode();
            if (action == KeyEvent.ACTION_MULTIPLE && event.getCharacters() != null) {
                commitTextWithNewlines(event.getCharacters());
                return true;
            }
            boolean hasMods = event.isCtrlPressed() || event.isAltPressed() || event.isMetaPressed();
            boolean isPrintable = event.getUnicodeChar() >= 32 && !hasMods && !isNavigationOrEditKey(keyCode);
            if (action == KeyEvent.ACTION_DOWN || action == KeyEvent.ACTION_UP) {
                if (!isPrintable) {
                    nativeOnKeyEvent(keyCode, action == KeyEvent.ACTION_DOWN, event.getMetaState());
                } else if (action == KeyEvent.ACTION_DOWN && !imeVisible) {
                    nativeOnImeCommitText(new String(Character.toChars(event.getUnicodeChar())));
                }
            }
            if (keyCode == KeyEvent.KEYCODE_BACK) {
                return super.dispatchKeyEvent(event);
            }
            return true;
        }
        return super.dispatchKeyEvent(event);
    }
}
