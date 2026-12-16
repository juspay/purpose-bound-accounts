Feature: Transfer reversal admin UI

  Scenario: Reverse button is visible on a posted transfer
    Given a normal account exists for holder "rev-ui-alice-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ui-alice-01" with origin IFSC "HDFC0041001" and account number "9041001001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 2000 paisa
    Then I land on the transfer detail page
    And the Reverse button is visible on the transfer detail page

  Scenario: Reverse button is absent on a pending transfer
    Given a normal account exists for holder "rev-ui-bob-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ui-bob-01" with origin IFSC "HDFC0042002" and account number "9042002001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination, set amount 1500, mark as pending, and submit
    Then the transfer detail page shows status "pending"
    And the Reverse button is not visible on the transfer detail page

  Scenario: Reverse button is absent on a reversal row
    Given a normal account exists for holder "rev-ui-carla-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ui-carla-01" with origin IFSC "HDFC0043003" and account number "9043003001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 2000 paisa
    Then I land on the transfer detail page
    When I click the Reverse button and submit the reverse form with amount 2000
    Then the transfer detail page shows a "Reversed by" link
    When I follow the "Reversed by" link
    Then the Reverse button is not visible on the transfer detail page
    And the transfer detail page shows that this row is a reversal

  Scenario: Reversal action flow updates the original transfer
    Given a normal account exists for holder "rev-ui-dan-01"
    And the normal account has balance 10000
    And a "education" account exists for holder "rev-ui-dan-01" with origin IFSC "HDFC0044004" and account number "9044004001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 4000 paisa
    Then I land on the transfer detail page
    When I click the Reverse button and submit the reverse form with amount 4000
    Then I land on the transfer detail page
    And the transfer detail page shows a "Reversed by" link

  Scenario: Reverse form shows InsufficientFunds when others-pool has been spent
    Given a normal account exists for holder "rev-ui-eve-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ui-eve-01" with origin IFSC "HDFC0045005" and account number "9045005001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 1000 paisa
    Then I land on the transfer detail page
    When the PB account spends 700 paisa on merchant "HOSP01" with MCC "8062"
    And I click the Reverse button and submit the reverse form with amount 1000
    Then the reverse form shows an InsufficientFunds error

  Scenario: Two partial reversals are listed and Reverse hides once the transfer is fully reversed
    Given a normal account exists for holder "rev-ui-fay-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ui-fay-01" with origin IFSC "HDFC0046001" and account number "9046001001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 3000 paisa
    Then I land on the transfer detail page
    When I click the Reverse button and submit the reverse form with amount 1000
    Then the transfer detail page lists 1 reversal
    And the page shows ₹20.00 left to reverse
    And the Reverse button is visible on the transfer detail page
    When I open the reverse form for that transfer
    Then the page shows ₹20.00 left to reverse
    When I click the Reverse button and submit the reverse form with amount 2000
    Then the transfer detail page lists 2 reversals
    And the page shows ₹0.00 left to reverse
    And the Reverse button is not visible on the transfer detail page
    When I open the reverse form for that transfer
    Then the reverse page says nothing is left to reverse, in place of the form

  Scenario: A pending partial reversal is listed on the transfer and can be posted from there
    Given a normal account exists for holder "rev-ui-gus-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ui-gus-01" with origin IFSC "HDFC0046002" and account number "9046002001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 3000 paisa
    Then I land on the transfer detail page
    When I open the reverse form for that transfer
    And I select "Hold as pending" mode
    And I enter 1000 as the refund amount paisa
    And I submit the reverse form
    Then the transfer detail page shows status "pending"
    When I post the pending reversal listed on the original transfer
    Then I am back on the original transfer's page
    And the reversal listed on the original transfer is "posted"
    And the transfer detail page shows status "posted"

  Scenario: The same reverse form sent twice makes one reversal
    Given a normal account exists for holder "rev-ui-hal-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ui-hal-01" with origin IFSC "HDFC0046003" and account number "9046003001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 3000 paisa
    Then I land on the transfer detail page
    When I open the reverse form for that transfer
    And I send the reverse form twice with amount 1000
    Then the transfer detail page lists 1 reversal
    And the page shows ₹20.00 left to reverse

  Scenario: A Post from the reversal list that fails shows why on the original transfer's page
    Given a normal account exists for holder "rev-ui-ivy-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ui-ivy-01" with origin IFSC "HDFC0046004" and account number "9046004001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 3000 paisa
    Then I land on the transfer detail page
    When I open the reverse form for that transfer
    And I select "Hold as pending" mode
    And I enter 1000 as the refund amount paisa
    And I submit the reverse form
    And the listed pending reversal is voided behind the original transfer's page, and I post it from that page
    Then I am back on the original transfer's page
    And the page shows the action error "Post failed" with "not in pending state"
    And the reversal listed on the original transfer is "voided"

  Scenario: A refused reverse form keeps what the operator entered
    Given a normal account exists for holder "rev-ui-jon-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ui-jon-01" with origin IFSC "HDFC0046005" and account number "9046005001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 3000 paisa
    Then I land on the transfer detail page
    When I open the reverse form for that transfer
    And I select "Hold as pending" mode
    And I fill the refund form with amount 3001, description "kept after an error" and timeout "90"
    And I submit the form, expecting a refusal
    Then the reverse form shows an error containing "is left to reverse"
    And the refund form keeps amount 3001, description "kept after an error", timeout "90" and "Hold as pending" selected
    And the transfer detail page lists 0 reversals
