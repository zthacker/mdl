defmodule MDL.DecodedCommand do
  @moduledoc """
  A decoded command (spec/api.md section 3.5).

  * `:family`, `:set`, `:packet`, `:command`: strings.
  * `:def_version`: the set artifact's digest.
  * `:arguments`: every argument of the catalog command, by name: a map of
    strings to values of each argument's type (an integer, a float, a
    boolean, a string for text or an enum's state, a binary for bytes, an
    integer of nanoseconds for an instant, or a list of them). A float is
    always finite: a payload that gives one that isn't is the error
    `:non_finite`.
  * `:defaulted`: the arguments the payload doesn't hold, which have their
    defaults, in the catalog's order: those the set doesn't encode, and
    those whose optional member is missing. A request made from
    `:arguments` leaves these out to encode to the same payload.
  * `:target`: the target's native id, an integer or a string, for a
    packet that holds it; `nil` otherwise.
  * `:link`: the raw value each of the packet's link fields holds, by the
    link value it holds: what the sender's link supplied, such as a
    sequence count. An empty map for a packet with none.
  * `:record`: each field's and checksum's raw value, as decoding the
    payload gives them.
  """

  defstruct [
    :family,
    :set,
    :def_version,
    :packet,
    :command,
    :arguments,
    :defaulted,
    :target,
    :link,
    :record
  ]

  @type t :: %__MODULE__{
          family: String.t(),
          set: String.t(),
          def_version: String.t(),
          packet: String.t(),
          command: String.t(),
          arguments: %{optional(String.t()) => MDL.value()},
          defaulted: [String.t()],
          target: MDL.native_id() | nil,
          link: %{optional(String.t()) => MDL.value()},
          record: %{optional(String.t()) => MDL.value()}
        }
end
