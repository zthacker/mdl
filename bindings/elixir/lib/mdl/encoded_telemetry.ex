defmodule MDL.EncodedTelemetry do
  @moduledoc """
  An encoded telemetry packet (spec/api.md section 3.6).

  * `:family`, `:set`, `:packet`: strings.
  * `:def_version`: the set artifact's digest, which decoding the payload
    stamps.
  * `:native_id`: the native id that sends it, an integer or a string.
  * `:payload`: what the link sends, a binary; a JSON family's payload is
    its UTF-8 text.
  * `:metadata`: the values the link frames the payload with, by name: a
    map of strings to integers or strings.
  * `:record`: each entry's raw value, as decoding the payload gives them.
  * `:event_time`: the event time decoding the payload gives:
    `{:at, ns}`, `{:since_boot, count, unit}`, or `{:ground, nil}` for a
    packet with no clock, which has no ground time until it's received.
  * `:booted`: when the asset booted, which the payload teaches as its
    set's correlation packet, or `nil`.
  """

  defstruct [
    :family,
    :set,
    :def_version,
    :packet,
    :native_id,
    :payload,
    :metadata,
    :record,
    :event_time,
    :booted
  ]

  @type t :: %__MODULE__{
          family: String.t(),
          set: String.t(),
          def_version: String.t(),
          packet: String.t(),
          native_id: MDL.native_id(),
          payload: binary(),
          metadata: %{optional(String.t()) => integer() | String.t()},
          record: %{optional(String.t()) => MDL.value()},
          event_time: MDL.encoded_event_time(),
          booted: MDL.instant() | nil
        }
end
