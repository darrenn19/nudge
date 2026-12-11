package io.github.darrenn19.nudge

/** What carries out the PC's input: [ShellControl] if its helper runs, else [ControlService]. */
interface ControlTarget {
    fun touch(pointer: Int, action: Int, x: Float, y: Float)
    fun scroll(x: Float, y: Float, dx: Int, dy: Int)
    fun pan(x: Float, y: Float, fx: Float, fy: Float)
    fun swipe(x: Float, y: Float, dxMm: Float, dyMm: Float)
    fun longPress(x: Float, y: Float)
    fun pinch(x: Float, y: Float, scale: Float, angle: Float, dxMm: Float, dyMm: Float)
    fun panEnd()
    fun key(key: Int, mods: Int)
    fun text(text: String)
    fun liftIfQuiet(quietMs: Long)
    fun release()
}
