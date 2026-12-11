class Vladini < Formula
  desc "Compress, convert and strip metadata of images, audio and video"
  homepage "https://github.com/bulbazavr1024/vladini"
  url "https://github.com/bulbazavr1024/vladini/releases/download/v0.3.0/vladini-macos-arm64.tar.gz"
  version "0.3.0"
  sha256 "620b2e24a3c4a02c6253f90848215833ae88ac439a1bdcb4f6d7f5a3bc9530f6"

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
