package cn.gavinliu.rpcacceptance;

import android.app.Activity;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.WindowManager;
import androidx.media3.common.C;
import androidx.media3.common.Format;
import androidx.media3.common.MediaItem;
import androidx.media3.common.MimeTypes;
import androidx.media3.common.PlaybackException;
import androidx.media3.common.Player;
import androidx.media3.common.TrackSelectionOverride;
import androidx.media3.common.TrackSelectionParameters;
import androidx.media3.common.Tracks;
import androidx.media3.exoplayer.util.EventLogger;
import androidx.media3.exoplayer.ExoPlayer;
import androidx.media3.ui.PlayerView;
import cn.gavinliu.rsproxycache.ProxyCacheClient;
import java.util.Collections;

public final class PlaybackActivity extends Activity {
    private static final String TAG = "RpcAcceptance";
    private ExoPlayer player;
    private ProxyCacheClient client;
    private boolean seekRequested;
    private boolean firstFrameRendered;
    private final Handler handler = new Handler(Looper.getMainLooper());

    @Override
    public void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        PlayerView view = new PlayerView(this);
        setContentView(view);
        String source = getIntent().getStringExtra("source");
        if (source == null) throw new IllegalArgumentException("Provide the source intent extra");
        String cacheRun = getIntent().getStringExtra("cacheRun");
        if (cacheRun != null && !cacheRun.matches("[A-Za-z0-9_-]+")) {
            throw new IllegalArgumentException("Invalid cache run name");
        }
        client = new ProxyCacheClient(this, null);
        new Thread(() -> {
            try {
                SampleApplication.configure(this, cacheRun == null ? "video" : "video-" + cacheRun,
                        Collections.singletonList(Uri.parse(source).getHost()));
                String url = client.playbackUrl(source);
                runOnUiThread(() -> {
                    if (!isDestroyed()) play(view, url);
                });
            } catch (Exception error) {
                Log.e(TAG, "Acceptance failed", error);
            }
        }).start();
    }

    private void play(PlayerView view, String url) {
        player = new ExoPlayer.Builder(this).build();
        view.setPlayer(player);
        view.setShowSubtitleButton(true);
        if (getIntent().getBooleanExtra("verifyTracks", false)) {
            player.addAnalyticsListener(new EventLogger());
        }
        player.addListener(new Player.Listener() {
            @Override
            public void onRenderedFirstFrame() {
                if (!firstFrameRendered) {
                    firstFrameRendered = true;
                    Log.i(TAG, "Rendered first frame");
                }
                seekOnce();
            }

            @Override
            public void onIsPlayingChanged(boolean playing) {
                if (playing) {
                    Log.i(TAG, "Playing");
                    if (getIntent().getBooleanExtra("verifyTracks", false) && !seekRequested) {
                        handler.postDelayed(PlaybackActivity.this::seekOnce, 1500);
                    }
                }
            }

            @Override
            public void onPlayerError(PlaybackException error) {
                Log.e(TAG, "Playback failed", error);
            }
        });
        MediaItem.Builder media = new MediaItem.Builder().setUri(url);
        if (getIntent().getBooleanExtra("hls", false)) {
            media.setMimeType(MimeTypes.APPLICATION_M3U8);
        }
        player.setMediaItem(media.build());
        player.prepare();
        player.play();
    }

    private void seekOnce() {
        if (player == null || seekRequested || !player.isCurrentMediaItemSeekable()) return;
        seekRequested = true;
        long target = player.getDuration() / 2;
        player.seekTo(target);
        verifySeek(target, 100);
    }

    private void verifySeek(long target, int attemptsLeft) {
        if (player == null) return;
        long position = player.getCurrentPosition();
        if (player.isPlaying() && position >= target + 250 && position < target + 5000) {
            Log.i(TAG, "Playing after seek at " + position + " (target " + target + ")");
            if (getIntent().getBooleanExtra("verifyTracks", false)) switchTracks();
        } else if (attemptsLeft > 0) {
            handler.postDelayed(() -> verifySeek(target, attemptsLeft - 1), 200);
        } else {
            Log.e(TAG, "Seek did not resume playback");
        }
    }

    private void switchTracks() {
        TrackSelectionParameters.Builder parameters = player.getTrackSelectionParameters().buildUpon();
        for (int type : new int[] { C.TRACK_TYPE_VIDEO, C.TRACK_TYPE_AUDIO, C.TRACK_TYPE_TEXT }) {
            Tracks.Group choice = null;
            int track = -1;
            Format currentVideo = player.getVideoFormat();
            for (Tracks.Group group : player.getCurrentTracks().getGroups()) {
                if (group.getType() != type) continue;
                for (int index = 0; index < group.length; index++) {
                    Format format = group.getTrackFormat(index);
                    if (!group.isTrackSupported(index) || (format.roleFlags & C.ROLE_FLAG_TRICK_PLAY) != 0) continue;
                    boolean alreadyPlaying = type == C.TRACK_TYPE_VIDEO && currentVideo != null
                            ? format.width == currentVideo.width && format.height == currentVideo.height
                            : group.isTrackSelected(index);
                    if (!alreadyPlaying) {
                        choice = group;
                        track = index;
                        break;
                    }
                }
                if (choice != null) break;
            }
            if (choice != null) {
                Log.i(TAG, "Selecting track type " + type + " " + choice.getTrackFormat(track));
                parameters.setTrackTypeDisabled(type, false)
                        .setOverrideForType(new TrackSelectionOverride(choice.getMediaTrackGroup(), track));
            }
        }
        player.setTrackSelectionParameters(parameters.build());
    }

    @Override
    protected void onStop() {
        if (player != null) {
            Log.i(TAG, "Paused on background at " + player.getCurrentPosition());
            player.pause();
        }
        super.onStop();
    }

    @Override
    protected void onStart() {
        super.onStart();
        if (player != null) {
            Log.i(TAG, "Resuming at " + player.getCurrentPosition());
            player.play();
        }
    }

    @Override
    protected void onDestroy() {
        handler.removeCallbacksAndMessages(null);
        if (player != null) player.release();
        player = null;
        client.close();
        super.onDestroy();
    }
}
