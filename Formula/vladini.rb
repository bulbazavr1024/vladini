class Vladini < Formula
  desc "Compress, convert and strip metadata of images, audio and video"
  homepage "https://github.com/bulbazavr1024/vladini"
  url "https://github.com/bulbazavr1024/vladini/releases/download/v0.5.0/vladini-macos-arm64.tar.gz"
  version "0.5.0"
  sha256 "e54e540ed6f6a599c81f4336cfb33d768f8d0641928297286b76c3cbd1c64cca"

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
