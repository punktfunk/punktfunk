# Vendored: Eigen 3.4.0 (unchanged)

- **Upstream:** <https://gitlab.com/libeigen/eigen>, tag `3.4.0`. The archive
  `eigen-3.4.0.tar.gz` GitLab serves for the tag had sha256
  `8586084f71f9bde545ee7fa6d00288b264a2b7ac3607b974e54d13e7162c1c72`.
- **Licence:** MPL-2.0 (`COPYING.MPL2`). `COPYING.README` is upstream's summary. Of the headers
  here, `Core/arch/Default/BFloat16.h` is Apache-2.0 (`COPYING.APACHE`), the `*_BLAS.h`,
  `*_LAPACKE.h`, `Assign_MKL.h` and `MKL_support.h` ones are Intel's under BSD-3-Clause
  (`COPYING.BSD`), and `Geometry/AlignedBox.h`, `Core/arch/Default/Half.h` and
  `LU/arch/InverseSize4.h` carry a further notice in the file; `NOTICES-IN-HEADERS.txt` has a
  copy of the three. No header here is LGPL:
  `crates/client/pf-psvr2/build.rs` defines `EIGEN_MPL2_ONLY`, which refuses one.
- **Used by:** `../monado` and `../../hands/pf_hands.cpp`, compiled into the macOS client.
- **Watch:** the row in `compliance/vendored-components.md`.

## What is copied

The modules the solver includes, each whole: `Cholesky`, `Core`, `Geometry`, `Householder`,
`Jacobi`, `LU`, `QR` and `SVD`, with their folders under `Eigen/src`, `Eigen/src/plugins`, and
`Image.h`, `Kernel.h` and `RealSvd2x2.h` of `Eigen/src/misc`. Every file is byte for byte
upstream's.

## Re-sync

Copy the same modules from the new tag. The solver's build names a header that is missing.
