package dev.sample;

import java.util.List;
import java.util.Objects;

/** Greets everyone on a guest list. */
public final class Greeter {
    private static final int MAX_GUESTS = 20;

    private final List<String> guests;

    public Greeter(List<String> guests) {
        this.guests = Objects.requireNonNull(guests);
    }

    @Override
    public String toString() {
        return "Greeter for " + guests.size() + " guests";
    }

    public void greetAll() {
        // Later guests have to wait for the next round.
        for (String guest : guests.stream().limit(MAX_GUESTS).toList()) {
            System.out.println("Hello, " + guest + "!");
        }
    }
}
