defmodule Beamarium.Application do
  @moduledoc false
  use Application

  @impl true
  def start(_type, _args) do
    children =
      case System.get_env("BEAMARIUM_SOCKET") do
        nil ->
          [Beamarium.Projects, Beamarium.Topology, Beamarium.Tests, Beamarium.Tracing]

        path ->
          [
            Beamarium.Projects,
            Beamarium.Topology,
            Beamarium.Tests,
            Beamarium.Tracing,
            {Beamarium.ProtocolServer, path}
          ]
      end

    # The core has no purpose without its shell connection, so a ProtocolServer crash ends
    # the app, and a permanent app takes the VM down with it.
    Supervisor.start_link(children,
      strategy: :one_for_one,
      max_restarts: 0,
      name: Beamarium.Supervisor
    )
  end
end
