defmodule DemoWeb.CounterLive do
  use Phoenix.LiveView

  def render(assigns) do
    ~H"""
    <div class="counter" id={"c-#{@id}"}>
      <span>{@count}</span>
      <button phx-click="inc">+</button>
      <%= if @count > 10 do %><b>big</b><% end %>
    </div>
    """
  end

  def handle_event("inc", _params, socket), do: {:noreply, update(socket, :count, &(&1 + 1))}
end
