//! The Punktfunk SteamVR driver. vrserver loads it, asks `HmdDriverFactory` for the device
//! provider, and calls the C++ classes in `shim.cpp`, which forward here. While the host runs a
//! VR session, SteamVR sees the client's headset, with the head pose from the host's pose plane.
//! Linux only: on any other target the library is empty.

#[cfg(target_os = "linux")]
mod driver;
#[cfg(target_os = "linux")]
mod ffi;
#[cfg(target_os = "linux")]
mod gpu;
#[cfg(target_os = "linux")]
mod link;
#[cfg(target_os = "linux")]
mod pose;
