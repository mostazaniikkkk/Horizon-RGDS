package dev.horizon.android;

import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.WindowManager;

/**
 * The game's view on a two-screen handheld's other screen. It only shows: touches do nothing.
 * It takes the focus (on the RG DS, a window that refuses it leaves the app without its pad
 * once the RG key moves the focus there) and forwards the pad to the game.
 */
final class TopScreen extends android.app.Presentation implements SurfaceHolder.Callback {
    /** horizon_client::dual_screen::AXES. */
    private static final int[] AXES = {
        MotionEvent.AXIS_X, MotionEvent.AXIS_Y, MotionEvent.AXIS_Z, MotionEvent.AXIS_RZ,
        MotionEvent.AXIS_HAT_X, MotionEvent.AXIS_HAT_Y, MotionEvent.AXIS_LTRIGGER,
        MotionEvent.AXIS_RTRIGGER, MotionEvent.AXIS_GAS, MotionEvent.AXIS_BRAKE
    };
    private final HorizonActivity activity;
    private final float[] values = new float[AXES.length];

    TopScreen(HorizonActivity activity, android.view.Display display) {
        super(activity, display);
        this.activity = activity;
    }

    @Override protected void onCreate(android.os.Bundle state) {
        super.onCreate(state);
        setCancelable(false);
        SurfaceView view = new SurfaceView(getContext());
        view.getHolder().addCallback(this);
        setContentView(view);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN
                | WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
                | WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS);
        hideBars();
    }

    @SuppressWarnings("deprecation")
    private void hideBars() {
        getWindow().getDecorView().setSystemUiVisibility(
                android.view.View.SYSTEM_UI_FLAG_FULLSCREEN
                        | android.view.View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                        | android.view.View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                        | android.view.View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                        | android.view.View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                        | android.view.View.SYSTEM_UI_FLAG_LAYOUT_STABLE);
    }

    @Override public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (focused) hideBars();
    }

    @Override public void surfaceCreated(SurfaceHolder holder) {}

    @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        activity.nativeTopSurface(holder.getSurface(), width, height);
    }

    @Override public void surfaceDestroyed(SurfaceHolder holder) {
        activity.nativeTopSurface(null, 0, 0);
    }

    @Override public boolean dispatchKeyEvent(KeyEvent event) {
        int code = event.getKeyCode();
        boolean down = event.getAction() == KeyEvent.ACTION_DOWN;
        if (code == KeyEvent.KEYCODE_BACK) {
            if (down && event.getRepeatCount() == 0) activity.nativeTopBack();
            return true;
        }
        if (KeyEvent.isGamepadButton(code) || event.isFromSource(InputDevice.SOURCE_GAMEPAD)) {
            if (event.getRepeatCount() == 0) {
                activity.nativeTopKey(event.getDeviceId(), code, down);
            }
            return true;
        }
        return super.dispatchKeyEvent(event);
    }

    @Override public boolean dispatchGenericMotionEvent(MotionEvent event) {
        if (!event.isFromSource(InputDevice.SOURCE_JOYSTICK)) {
            return super.dispatchGenericMotionEvent(event);
        }
        for (int i = 0; i < AXES.length; i++) values[i] = event.getAxisValue(AXES[i]);
        activity.nativeTopMotion(event.getDeviceId(), values);
        return true;
    }

    @Override public boolean dispatchTouchEvent(MotionEvent event) {
        return true;
    }
}
