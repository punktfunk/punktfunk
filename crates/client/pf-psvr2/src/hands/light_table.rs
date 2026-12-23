//! The 17 lights and the motion sensor's mount of a PS VR2 Sense controller, the same for every
//! controller of the model. A calibration file that carries its own numbers wins over these.
//!
//! Origin: these numbers were read out of Sony's PC driver for the PS VR2. We did not measure
//! them. They come through `pssense_led_model.h` of Monado's Mac port (Copyright 2026, Beyley
//! Cardellio, BSL-1.0; commit and licence text in `vendor/monado`), which says "Data extracted
//! from Sony's PC driver". The maintainer decided on 2026-12-23 that Punktfunk ships them.
//!
//! Only [`TABLE_SCALE`] is ours.

use crate::Side;

/// True metres per metre of the driver's light places. Measured as 1.018 ± 0.005 against the
/// factory's camera places, the controllers' accelerometers and the headset's own tracking. A
/// calibration file without a table therefore gives its cameras' places in true metres.
const TABLE_SCALE: f64 = 1.02;

/// The left controller's lights as the driver has them: place in metres, then facing. The right
/// controller is its mirror image in x.
const LEFT_LIGHTS: [[f64; 6]; 17] = [
    [
        -0.012054, -0.055213, 0.038152, -0.176485, -0.811967, 0.556384,
    ],
    [
        -0.033088, -0.055236, 0.02019, -0.426232, -0.891845, -0.151455,
    ],
    [-0.053695, -0.031009, 0.02835, -0.788493, -0.45635, 0.412339],
    [
        -0.066986, -0.010505, 0.008679, -0.980055, -0.153898, 0.125726,
    ],
    [-0.063505, 0.024601, 0.004185, -0.930796, 0.360502, 0.060482],
    [-0.047803, 0.044966, 0.018502, -0.701817, 0.660177, 0.267618],
    [0.045472, -0.027042, 0.043022, 0.667492, -0.396842, 0.630056],
    [
        0.059535, -0.013977, 0.028536, 0.961512, -0.273488, -0.026435,
    ],
    [0.06106, 0.014608, 0.024725, 0.984435, 0.154641, -0.083507],
    [0.050994, 0.027255, 0.036184, 0.748123, 0.399672, 0.529693],
    [0.048475, 0.043025, 0.018776, 0.795992, 0.580182, -0.172584],
    [0.030569, 0.053446, 0.02935, 0.448555, 0.783814, 0.429458],
    [0.018498, 0.063913, 0.01123, 0.346695, 0.893406, -0.285708],
    [-0.002748, 0.06426, 0.022718, -0.04015, 0.942362, 0.332178],
    [
        -0.029078, 0.013435, -0.060735, -0.417589, 0.258817, -0.870996,
    ],
    [0.001067, 0.013435, -0.067327, 0.014114, 0.2588, -0.965828],
    [0.031783, 0.013435, -0.05927, 0.458628, 0.258803, -0.850106],
];

/// Turns the motion sensor's axes into the light frame: -50.27 degrees about x, as x, y, z, w.
pub const SENSOR_TURN: [f64; 4] = [-0.4247525240647496, 0.0, 0.0, 0.9053095013864729];

/// The motion sensor in the light frame, metres, unscaled: nothing measured its place.
pub fn sensor_place(side: Side) -> [f64; 3] {
    match side {
        Side::Left => [0.0093727, -0.0122481, -0.0060039],
        Side::Right => [-0.0200727, -0.0122481, -0.0060039],
    }
}

/// Place, in true metres, and facing of each light of `side`, in the light frame.
pub fn lights(side: Side) -> [[f64; 6]; 17] {
    let mirror = match side {
        Side::Left => 1.0,
        Side::Right => -1.0,
    };
    LEFT_LIGHTS.map(|[x, y, z, nx, ny, nz]| {
        let place = [mirror * x, y, z].map(|v| v * TABLE_SCALE);
        [place[0], place[1], place[2], mirror * nx, ny, nz]
    })
}
