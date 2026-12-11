class Vladini < Formula
  desc "Compress, convert and strip metadata of images, audio and video"
  homepage "https://github.com/bulbazavr1024/vladini"
  url "https://github.com/bulbazavr1024/vladini/releases/download/v0.5.1/vladini-macos-arm64.tar.gz"
  version "0.5.1"
  sha256 "98475548bcb6c21901f0de6727e00a3bdf2f3506784f99a5ab3b9f3c8995774f"

  depends_on arch: :arm64
  depends_on :macos
  depends_on "ffmpeg"

  def install
    bin.install "vladini"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/vladini --version")
  end
end
