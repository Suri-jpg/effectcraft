package ai.storyteller.effectcraft;

import android.app.Activity;
import android.app.NativeActivity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.graphics.Insets;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.inputmethod.InputMethodManager;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

public class EffectCraftActivity extends NativeActivity {
    static {
        System.loadLibrary("effectcraft_android");
    }

    private static final int SAF_MODE_OPEN = 0;
    private static final int SAF_MODE_SAVE = 1;
    private static final int SAF_MODE_FOLDER = 2;

    private static native void nativeRegisterActivity(EffectCraftActivity activity);
    private static native void nativeOnSafeAreaInsets(float left, float top, float right, float bottom);
    private static native void nativeOnSafResult(int requestId, String[] paths, String error);
    private static native void nativeOnImeCommitText(String text);
    private static native void nativeOnKeyEvent(int keyCode, boolean pressed, int metaState);

    private final Map<Integer, Integer> pendingModes = new HashMap<>();
    private final Object audioLock = new Object();
    private AudioTrack audioTrack;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        nativeRegisterActivity(this);
        installSafeAreaListener();
    }

    @Override
    protected void onDestroy() {
        audioClose();
        super.onDestroy();
    }

    private void installSafeAreaListener() {
        View decor = getWindow() != null ? getWindow().getDecorView() : null;
        if (decor == null) {
            return;
        }
        decor.setOnApplyWindowInsetsListener((view, insets) -> {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                Insets bars = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                nativeOnSafeAreaInsets(bars.left, bars.top, bars.right, bars.bottom);
            } else {
                nativeOnSafeAreaInsets(
                        insets.getSystemWindowInsetLeft(),
                        insets.getSystemWindowInsetTop(),
                        insets.getSystemWindowInsetRight(),
                        insets.getSystemWindowInsetBottom()
                );
            }
            return view.onApplyWindowInsets(insets);
        });
        decor.requestApplyInsets();
    }

    public String getAppFilesDir() {
        File dir = getFilesDir();
        return dir != null ? dir.getAbsolutePath() : null;
    }

    public void setSoftKeyboardVisible(final boolean visible) {
        runOnUiThread(() -> {
            InputMethodManager imm = (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
            View decor = getWindow() != null ? getWindow().getDecorView() : null;
            if (imm == null || decor == null) {
                return;
            }
            if (visible) {
                imm.showSoftInput(decor, InputMethodManager.SHOW_IMPLICIT);
            } else {
                imm.hideSoftInputFromWindow(decor.getWindowToken(), 0);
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
            List<String> paths = new ArrayList<>();
            if (mode == SAF_MODE_FOLDER) {
                File dir = new File(getFilesDir(), "projects");
                dir.mkdirs();
                paths.add(dir.getAbsolutePath());
            } else if (mode == SAF_MODE_SAVE) {
                Uri uri = data.getData();
                if (uri != null) {
                    String name = queryDisplayName(uri, "Untitled.ecproj");
                    File outDir = new File(getFilesDir(), "exports");
                    outDir.mkdirs();
                    paths.add(new File(outDir, name).getAbsolutePath());
                }
            } else {
                ClipData clip = data.getClipData();
                if (clip != null) {
                    for (int i = 0; i < clip.getItemCount(); i++) {
                        Uri uri = clip.getItemAt(i).getUri();
                        if (uri != null) {
                            paths.add(copyUriToCache(uri));
                        }
                    }
                } else if (data.getData() != null) {
                    paths.add(copyUriToCache(data.getData()));
                }
            }
            nativeOnSafResult(requestCode, paths.toArray(new String[0]), null);
        } catch (Throwable t) {
            nativeOnSafResult(requestCode, null, t.getMessage() != null ? t.getMessage() : "SAF import failed");
        }
    }

    private String queryDisplayName(Uri uri, String fallback) {
        try (Cursor c = getContentResolver().query(uri, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (idx >= 0) {
                    String name = c.getString(idx);
                    if (name != null && !name.isEmpty()) {
                        return name.replace('/', '_');
                    }
                }
            }
        } catch (Throwable ignored) {
        }
        return fallback;
    }

    private String copyUriToCache(Uri uri) throws Exception {
        String name = queryDisplayName(uri, "imported_" + System.currentTimeMillis());
        File dir = new File(getCacheDir(), "saf_imports");
        dir.mkdirs();
        File dst = new File(dir, name);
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
        }
        return dst.getAbsolutePath();
    }

    public boolean audioOpen(int sampleRate) {
        synchronized (audioLock) {
            audioClose();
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
                track.play();
                audioTrack = track;
                return true;
            } catch (Throwable t) {
                return false;
            }
        }
    }

    public void audioWrite(float[] samples) {
        AudioTrack track;
        synchronized (audioLock) {
            track = audioTrack;
        }
        if (track != null && samples != null && samples.length > 0) {
            track.write(samples, 0, samples.length, AudioTrack.WRITE_BLOCKING);
        }
    }

    public void audioClose() {
        synchronized (audioLock) {
            if (audioTrack != null) {
                try {
                    audioTrack.pause();
                    audioTrack.flush();
                    audioTrack.release();
                } catch (Throwable ignored) {
                }
                audioTrack = null;
            }
        }
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        if (event != null) {
            int action = event.getAction();
            if (action == KeyEvent.ACTION_MULTIPLE && event.getCharacters() != null) {
                nativeOnImeCommitText(event.getCharacters());
                return true;
            }
            if (action == KeyEvent.ACTION_DOWN || action == KeyEvent.ACTION_UP) {
                nativeOnKeyEvent(event.getKeyCode(), action == KeyEvent.ACTION_DOWN, event.getMetaState());
                if (action == KeyEvent.ACTION_DOWN) {
                    int uc = event.getUnicodeChar();
                    if (uc >= 32) {
                        nativeOnImeCommitText(new String(Character.toChars(uc)));
                    }
                }
            }
        }
        return super.dispatchKeyEvent(event);
    }
}
