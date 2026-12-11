class Vladini < Formula
  desc "Compress, convert and strip metadata of images, audio and video"
  homepage "https://github.com/bulbazavr1024/vladini"
  url "https://github.com/bulbazavr1024/vladini/releases/download/v0.4.0/vladini-macos-arm64.tar.gz"
  version "0.4.0"
  sha256 "25ef3edf41a53d2f22b3f21b5496cfd0a6d0ed38eca8cb86ef7d375ccd03afe8"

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
