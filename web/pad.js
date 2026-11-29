// A controller on the touch screen. The page hands the browser's gamepad
// list to SDL with one more gamepad in it, whose buttons and stick are the
// ones drawn here, so the emulator reads it as it reads any controller.
'use strict';

const sbPad = (() => {
  // The "standard" gamepad's layout. The face buttons are named as on a
  // Switch, which the emulator's own names follow: A on the right.
  const BUTTONS = { B: 0, A: 1, Y: 2, X: 3, L: 4, R: 5, ZL: 6, ZR: 7, '-': 8, '+': 9 };
  const [UP, DOWN, LEFT, RIGHT] = [12, 13, 14, 15];
  const pressed = new Array(17).fill(false);
  const axes = [0, 0, 0, 0];
  const pad = {
    id: 'Touch screen (STANDARD GAMEPAD)',
    index: 4,
    connected: true,
    mapping: 'standard',
    get timestamp() { return performance.now(); },
    get axes() { return axes; },
    get buttons() { return pressed.map(down => ({ pressed: down, touched: down, value: down ? 1 : 0 })); },
  };

  // Before the emulator starts: SDL lists the gamepads once at its start
  // and hears of later ones only from the browser's events.
  function install() {
    const real = navigator.getGamepads ? navigator.getGamepads.bind(navigator) : () => [];
    navigator.getGamepads = () => {
      const pads = Array.from(real() || []);
      // Past the browser's own, which keep their places.
      while (pads.length < pad.index) pads.push(null);
      pads[pad.index] = pad;
      return pads;
    };
  }

  // Follows one finger on `element` from where it lands to where it lifts,
  // also outside the element.
  function follow(element, moved, lifted) {
    element.addEventListener('pointerdown', event => {
      event.preventDefault();
      element.setPointerCapture(event.pointerId);
      element.classList.add('down');
      moved(event);
    });
    element.addEventListener('pointermove', event => {
      if (element.hasPointerCapture(event.pointerId)) moved(event);
    });
    const lift = event => {
      if (!element.hasPointerCapture(event.pointerId)) return;
      element.releasePointerCapture(event.pointerId);
      element.classList.remove('down');
      lifted();
    };
    element.addEventListener('pointerup', lift);
    element.addEventListener('pointercancel', lift);
  }

  // Where the finger is from the element's center, with its edge at 1.
  function offset(element, event) {
    const box = element.getBoundingClientRect();
    return [
      (event.clientX - box.left - box.width / 2) / (box.width / 2),
      (event.clientY - box.top - box.height / 2) / (box.height / 2),
    ];
  }

  function wire(root) {
    for (const element of root.querySelectorAll('[data-button]')) {
      const button = BUTTONS[element.dataset.button];
      follow(element, () => { pressed[button] = true; }, () => { pressed[button] = false; });
    }
    const cross = root.querySelector('#pad-cross');
    follow(cross, event => {
      const [x, y] = offset(cross, event);
      // A third of the way out, so that the middle presses nothing and
      // the corners press two.
      pressed[LEFT] = x < -0.33;
      pressed[RIGHT] = x > 0.33;
      pressed[UP] = y < -0.33;
      pressed[DOWN] = y > 0.33;
      cross.dataset.held = [pressed[UP] && 'up', pressed[DOWN] && 'down', pressed[LEFT] && 'left', pressed[RIGHT] && 'right']
        .filter(Boolean).join(' ');
    }, () => {
      pressed[UP] = pressed[DOWN] = pressed[LEFT] = pressed[RIGHT] = false;
      cross.dataset.held = '';
    });
    const stick = root.querySelector('#pad-stick');
    const knob = stick.firstElementChild;
    follow(stick, event => {
      let [x, y] = offset(stick, event);
      const length = Math.hypot(x, y);
      if (length > 1) [x, y] = [x / length, y / length];
      [axes[0], axes[1]] = [x, y];
      knob.style.transform = `translate(${x * 50}%, ${y * 50}%)`;
    }, () => {
      axes[0] = axes[1] = 0;
      knob.style.transform = '';
    });
    // A long press must not select text or open the browser's menu.
    root.addEventListener('contextmenu', event => event.preventDefault());
  }

  return { install, wire };
})();
