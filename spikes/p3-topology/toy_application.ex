defmodule Target.Application do
  use Application
  def start(_t, _a) do
    children = [
      {Registry, keys: :unique, name: Target.Reg},
      %{id: :workers, start: {Supervisor, :start_link, [[Target.Counter, {Task.Supervisor, name: Target.Tasks}], [strategy: :one_for_one, name: Target.Workers]]}, type: :supervisor},
      {DynamicSupervisor, name: Target.Dyn, strategy: :one_for_one}
    ]
    {:ok, sup} = Supervisor.start_link(children, strategy: :one_for_one, name: Target.Sup)
    n = String.to_integer(System.get_env("DYN", "10000"))
    for i <- 1..n, do: DynamicSupervisor.start_child(Target.Dyn, {Agent, fn -> i end})
    {:ok, sup}
  end
end
