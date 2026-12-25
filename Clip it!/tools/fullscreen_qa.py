"""Interactive test pattern for the recorder. Requires the Python glfw package."""
import ctypes as c
import sys
import time
import glfw

assert glfw.init()
try:
    monitor=glfw.get_primary_monitor()
    mode=glfw.get_video_mode(monitor)
    win=glfw.create_window(640,360,'Clip it! fullscreen test',None,None)
    assert win
    glfw.make_context_current(win)
    glfw.swap_interval(1)
    gl=c.WinDLL('opengl32')
    gl.glClearColor.argtypes=[c.c_float]*4
    for full,secs in [(False,1),(True,6),(False,1),(True,6),(False,1)]:
        if full and '--exclusive' in sys.argv:
            glfw.set_window_monitor(win,monitor,0,0,*mode.size,mode.refresh_rate)
        elif full:
            glfw.set_window_attrib(win,glfw.DECORATED,False)
            glfw.set_window_pos(win,0,0)
            # Avoid automatic promotion to exclusive fullscreen by the graphics driver.
            glfw.set_window_size(win,mode.size.width,mode.size.height-1)
            assert glfw.get_window_size(win) == (mode.size.width,mode.size.height-1)
        else:
            glfw.set_window_attrib(win,glfw.DECORATED,True)
            glfw.set_window_monitor(win,None,220,220,640,360,glfw.DONT_CARE)
        print('actual size',glfw.get_window_size(win))
        start=time.monotonic()
        frames=hidden=0
        while time.monotonic()-start<secs:
            if glfw.window_should_close(win) or glfw.get_key(win,glfw.KEY_ESCAPE):
                sys.exit(1)
            gl.glClearColor(.08,.15+(time.monotonic()-start)*.04,.24,1)
            gl.glClear(0x4000)
            glfw.swap_buffers(win)
            glfw.poll_events()
            info=(c.c_ulonglong*3)(24)
            if c.windll.user32.GetCursorInfo(c.byref(info)) and not (info[0]>>32)&1:
                hidden+=1
            frames+=1
        print('fullscreen',full,'focused',glfw.get_window_attrib(win,glfw.FOCUSED),'frames',frames,'OS cursor hidden',hidden)
finally:
    glfw.terminate()