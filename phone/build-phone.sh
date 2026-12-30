#!/bin/zsh
# Makes the Xcode project for the iPhone app, with the Rust part ready to go. Once:
#   brew install xcodegen
#   rustup target add aarch64-apple-ios aarch64-apple-ios-sim
# Then open phone/ios/Sidekid.xcodeproj, choose your own team under Signing, and run.
set -e
cd "${0:A:h}/.."
export IPHONEOS_DEPLOYMENT_TARGET=17.0
for target in aarch64-apple-ios aarch64-apple-ios-sim; do
  cargo build --release --locked -p sidekid-phone --target $target --target-dir target/phone
done
cd phone/ios && xcodegen --quiet
