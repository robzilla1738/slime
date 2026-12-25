class Slime < Formula
  desc "Zero-GC, lifetime-free systems programming language with deterministic replay"
  homepage "https://github.com/robzilla1738/slime"
  version "0.5.0"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    on_arm do
      url "https://github.com/robzilla1738/slime/releases/download/v0.5.0/slime-0.5.0-macos-arm64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
    on_intel do
      url "https://github.com/robzilla1738/slime/releases/download/v0.5.0/slime-0.5.0-macos-x86_64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/robzilla1738/slime/releases/download/v0.5.0/slime-0.5.0-linux-arm64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
    on_intel do
      url "https://github.com/robzilla1738/slime/releases/download/v0.5.0/slime-0.5.0-linux-x86_64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  def install
    bin.install "bin/slime"
    pkgshare.install Dir["share/slime/*"]
  end

  test do
    assert_match "slime", shell_output("#{bin}/slime --version")
  end
end
