defmodule Beamarium.MixProject do
  use Mix.Project

  def project do
    [
      app: :beamarium_core,
      version: "0.1.0",
      elixir: "~> 1.20",
      start_permanent: true,
      deps: []
    ]
  end

  def application do
    [
      extra_applications: [:logger],
      mod: {Beamarium.Application, []}
    ]
  end
end
