//! The Punktfunk SteamVR driver. vrserver loads it, asks `HmdDriverFactory` for the device
//! provider, and calls the C++ classes in `shim.cpp`, which forward here. While the host runs a
//! VR session, SteamVR sees the client's headset and controllers, with the poses and inputs from
//! the host's pose plane, and each frame SteamVR finishes goes into a buffer the host lent.
//! Linux only: on any other target the library is empty.

#[cfg(all(test, target_os = "linux"))]
mod colour;
#[cfg(target_os = "linux")]
mod controller;
#[cfg(target_os = "linux")]
mod driver;
#[cfg(target_os = "linux")]
mod ffi;
#[cfg(all(test, target_os = "linux"))]
mod footprint;
#[cfg(target_os = "linux")]
mod fov;
#[cfg(target_os = "linux")]
mod gpu;
#[cfg(target_os = "linux")]
mod link;
#[cfg(target_os = "linux")]
mod pose;
#[cfg(target_os = "linux")]
mod present;
#[cfg(target_os = "linux")]
mod squeeze;
#[cfg(target_os = "linux")]
mod sync;
