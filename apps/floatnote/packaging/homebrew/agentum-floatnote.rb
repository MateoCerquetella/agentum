cask "agentum-floatnote" do
  version "0.1.0-beta.1"
  sha256 ENV.fetch("FLOATNOTE_DMG_SHA256")

  url ENV.fetch("FLOATNOTE_DMG_URL")
  name "Agentum Floatnote"
  desc "Floating Markdown notes for Agentum"
  homepage "https://github.com/MateoCerquetella/agentum"

  app "Agentum Floatnote.app"
end
